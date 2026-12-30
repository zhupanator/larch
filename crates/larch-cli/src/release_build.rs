//! Build and package one tagged release on the operator's Mac.
//!
//! The release workflow signs this archive but does not compile it, so every
//! check of the executable runs here. The tests of the commit ran in CI. The
//! build sees a fixed environment: no ambient compiler flag, credential, or
//! larch variable reaches it, and local paths are remapped out of the
//! executable.

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    os::unix::process::ExitStatusExt as _,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use larch_adapters::{
    ReleaseCargoEnd, run_release_cargo,
    runtime::{Cancellation, LarchRuntime},
};
use nix::sys::signal::Signal;

use crate::{
    release_assets,
    release_worktree::{
        KeptWorktree, ReleaseCommits, Worktrees, discard_finished, require_private,
    },
};

const TARGET: &str = "aarch64-apple-darwin";
const DEPLOYMENT_TARGET: &str = "11.0";
/// How long a `cargo` call may take to end after it is asked to stop. Then it is
/// killed. The background job runner kills this process 2 s after asking it to
/// stop.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// The only ambient variables the build may see.
const INHERITED: [&str; 8] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "TMPDIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
];

pub struct BuildIdentity<'a> {
    pub version: &'a str,
    pub tag: &'a str,
    /// The tagged projection commit, which is the commit that gets built.
    pub projection_commit: &'a str,
    /// The projection's first parent: the merged release commit on `main`.
    pub merged_commit: &'a str,
}

/// One packaged archive and the metadata fragment that names its digest.
pub struct BuiltArchive {
    pub name: String,
    pub archive: Vec<u8>,
    pub fragment: String,
}

/// Why a build ended without a result.
#[derive(Debug, Eq, PartialEq)]
pub struct BuildFailure {
    pub message: String,
    /// The next call may continue from the compiled work. Not when a process of
    /// the build may have outlived it and still write there, and not when the
    /// executable itself is bad: Cargo would not build it again.
    pub reusable: bool,
}

impl From<String> for BuildFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            reusable: true,
        }
    }
}

impl BuildFailure {
    const fn unusable(message: String) -> Self {
        Self {
            message,
            reusable: false,
        }
    }
}

/// Compile the release executable in `worktree`, and run nothing.
///
/// Cargo reuses this work when [`build`] runs in the same directory with the
/// same environment, so both take them from the same functions. The early build
/// has no `identity`, because the release commits do not exist yet. Only the
/// thin executable of `larch-cli` reads them, so only that has to be compiled
/// again once they do. With an `identity`, this compiles everything `build` will need, and so
/// proves that work from an earlier build is usable.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, a compile fails,
/// `cancellation` fires, or `worktree` is not a checkout of the identity's
/// tagged commit.
pub fn compile(
    worktree: &Path,
    identity: Option<&BuildIdentity<'_>>,
    cancellation: &Cancellation,
) -> Result<(), BuildFailure> {
    require_apple_silicon()?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;
    if let Some(identity) = identity {
        release_assets::verify_candidate_checkout(
            worktree,
            identity.tag,
            identity.projection_commit,
        )?;
    }
    let phase = if identity.is_some() {
        "kept worktree: release compile"
    } else {
        "early build: release compile"
    };
    compile_release(
        phase,
        worktree,
        identity,
        &environment,
        &roots,
        cancellation,
    )
}

/// Compile the release executable, the only `cargo` call a release makes.
fn compile_release(
    phase: &str,
    worktree: &Path,
    identity: Option<&BuildIdentity<'_>>,
    environment: &[(OsString, OsString)],
    roots: &[(String, &'static str)],
    cancellation: &Cancellation,
) -> Result<(), BuildFailure> {
    let mut environment = environment.to_vec();
    environment.extend(remap_environment(roots));
    if let Some(identity) = identity {
        environment.extend(commit_environment(identity));
    }
    cargo(
        phase,
        worktree,
        &build_arguments(),
        &environment,
        cancellation,
    )
}

fn require_apple_silicon() -> Result<(), String> {
    if (env::consts::OS, env::consts::ARCH) == ("macos", "aarch64") {
        Ok(())
    } else {
        Err("larch's executable must be built on an Apple Silicon Mac".to_owned())
    }
}

/// Build the archive from `worktree`, a clean checkout of the tagged commit.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, the checkout is
/// not the tagged commit, `cancellation` fires, or the build or any check of the
/// executable fails.
pub fn build(
    worktree: &Path,
    identity: &BuildIdentity<'_>,
    cancellation: &Cancellation,
) -> Result<BuiltArchive, BuildFailure> {
    require_apple_silicon()?;
    release_assets::verify_candidate_checkout(worktree, identity.tag, identity.projection_commit)?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;

    compile_release(
        "release compile",
        worktree,
        Some(identity),
        &environment,
        &roots,
        cancellation,
    )?;

    timed("executable checks and packaging", || {
        check_and_package(worktree, identity, &environment, &roots)
    })
}

/// Compile the executable of a local patched copy in `worktree`, with a
/// release's environment and checks but without its commits: a patched copy
/// never supplies release provenance.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, `cancellation`
/// fires, or the compile or a check of the executable fails.
pub fn patched(worktree: &Path, cancellation: &Cancellation) -> Result<PathBuf, String> {
    require_apple_silicon()?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;
    compile_release(
        "patched copy: compile",
        worktree,
        None,
        &environment,
        &roots,
        cancellation,
    )
    .and_then(|()| check_executable(worktree, &environment, &roots))
    .map_err(|failure| failure.message)
}

/// What a build on this Mac needs and does not find, if anything.
pub fn missing_tool() -> Option<String> {
    let path = env::var_os("PATH").unwrap_or_default();
    let found = |name: &str| env::split_paths(&path).any(|dir| dir.join(name).is_file());
    if !found("cargo") {
        return Some(
            "no Rust toolchain: `cargo` is not on PATH; install it from https://rustup.rs"
                .to_owned(),
        );
    }
    ["cc", "lipo", "otool", "codesign"]
        .into_iter()
        .find(|name| !found(name))
        .map(|name| format!("`{name}` is not on PATH; run `xcode-select --install`"))
}

/// What `executable` prints when called with `arguments`, without its final
/// newlines only, as the launcher's command substitution reads it.
pub fn reported(executable: &Path, arguments: &[&str]) -> Result<String, String> {
    let program = executable
        .to_str()
        .ok_or_else(|| "the built executable's path is not UTF-8".to_owned())?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let directory = executable.parent().unwrap_or_else(|| Path::new("/"));
    capture(directory, program, arguments, &base_environment(ambient))
        .map(|text| text.trim_end_matches('\n').to_owned())
        .map_err(|failure| failure.message)
}

/// Check the compiled release executable, sign it for this Mac, and package it.
fn check_and_package(
    worktree: &Path,
    identity: &BuildIdentity<'_>,
    environment: &[(OsString, OsString)],
    roots: &[(String, &'static str)],
) -> Result<BuiltArchive, BuildFailure> {
    let binary = check_executable(worktree, environment, roots)?;
    Ok(package(worktree, &binary, identity)?)
}

/// Check the compiled release executable and sign it for this Mac.
///
/// An executable whose content fails a check makes the compiled work unusable.
fn check_executable(
    worktree: &Path,
    environment: &[(OsString, OsString)],
    roots: &[(String, &'static str)],
) -> Result<PathBuf, BuildFailure> {
    let binary = worktree.join("target").join(TARGET).join("release/larch");
    let path = binary
        .to_str()
        .ok_or_else(|| "release worktree path is not UTF-8".to_owned())?;
    let architectures = capture(worktree, "lipo", &["-archs", path], environment)?;
    if architectures.trim() != "arm64" {
        return Err(BuildFailure::unusable(format!(
            "release executable architecture is {}, not arm64",
            architectures.trim()
        )));
    }
    let load_commands = capture(worktree, "otool", &["-l", path], environment)?;
    if minimum_macos(&load_commands) != Some(DEPLOYMENT_TARGET) {
        return Err(BuildFailure::unusable(format!(
            "release executable does not target macOS {DEPLOYMENT_TARGET}"
        )));
    }
    let bytes = fs::read(&binary).map_err(|error| error.to_string())?;
    if let Some(root) = embedded_root(&bytes, roots) {
        return Err(BuildFailure::unusable(format!(
            "release executable embeds the local path {root}"
        )));
    }
    run(
        worktree,
        "codesign",
        &["--force", "--sign", "-", "--timestamp=none", path],
        environment,
    )?;
    run(
        worktree,
        "codesign",
        &["--verify", "--verbose=2", path],
        environment,
    )?;
    Ok(binary)
}

/// Return the archive of this release, from the work kept below `root` as far as
/// that is usable.
///
/// A finished archive is returned as it is. Otherwise `build` runs in the kept
/// worktree, after `compile` proved any compiled work there usable, or in a
/// temporary worktree when the kept one cannot be had. A success removes the kept
/// worktree once the archive is kept. An archive that could not be kept, a stop,
/// or a failure that says nothing against the compiled work leaves it for the next
/// call. [`forget`] then removes it after the publication.
///
/// # Errors
/// Returns an error from `build` or `wait`, or a failure to make the worktree.
pub fn archive(
    root: &Path,
    worktrees: &Worktrees<'_>,
    identity: &BuildIdentity<'_>,
    license: &[u8],
    compile: impl FnOnce(&Path) -> Result<(), BuildFailure>,
    build: impl FnOnce(&Path) -> Result<BuiltArchive, BuildFailure>,
    wait: impl FnMut(Duration) -> Result<(), String>,
) -> Result<BuiltArchive, String> {
    let commits = ReleaseCommits {
        tagged: identity.projection_commit,
        merged: identity.merged_commit,
    };
    let mut used = None;
    let (archive, kept) = kept_or_built(root, identity, license, || {
        match KeptWorktree::claim(root, worktrees, commits, compile, wait)? {
            Some(claimed) => used.insert(claimed).run(build),
            None => worktrees.with_temporary(commits.tagged, "larch-release-build-", |worktree| {
                build(worktree).map_err(|failure| failure.message)
            }),
        }
    })?;
    if let Some(used) = used {
        if kept {
            // Removing gigabytes takes a while. The archive is kept by now, so a
            // stop here costs nothing.
            used.discard();
        } else {
            used.leave_ready();
        }
    }
    Ok(archive)
}

/// Return the archive kept below `root` for exactly this release, or `build` one
/// and keep it. Also returns whether the archive is kept now.
///
/// A kept archive must pass every check that needs no build: identity, target,
/// size, digest, archive layout, and license.
///
/// # Errors
/// Returns only an error from `build`. An archive that cannot be kept is a
/// warning.
fn kept_or_built(
    root: &Path,
    identity: &BuildIdentity<'_>,
    license: &[u8],
    build: impl FnOnce() -> Result<BuiltArchive, String>,
) -> Result<(BuiltArchive, bool), String> {
    let directory = kept_directory(root, identity);
    if directory.exists() {
        let kept = require_private(root).and_then(|()| {
            release_assets::read_packaged(
                &directory,
                identity.version,
                identity.tag,
                identity.projection_commit,
                TARGET,
                license,
            )
        });
        match kept {
            Ok((name, archive, fragment)) => {
                eprintln!("release build: using the archive finished earlier for this commit");
                let archive = BuiltArchive {
                    name,
                    archive,
                    fragment,
                };
                return Ok((archive, true));
            }
            Err(error) => eprintln!("release build: cannot use the kept archive: {error}"),
        }
    }
    let finished = build()?;
    let kept = keep(root, &directory, &finished);
    if let Err(error) = &kept {
        eprintln!("release build: the finished archive was not kept: {error}");
    }
    Ok((finished, kept.is_ok()))
}

/// Each tagged commit has its own directory, so one release never replaces or
/// deletes the archive of another.
fn kept_directory(root: &Path, identity: &BuildIdentity<'_>) -> PathBuf {
    root.join(format!("archive-{}", identity.projection_commit))
}

/// Put a complete directory in place at once.
fn keep(root: &Path, directory: &Path, finished: &BuiltArchive) -> Result<(), String> {
    require_private(root)?;
    let new = tempfile::tempdir_in(root).map_err(|error| error.to_string())?;
    release_assets::write_packaged(
        new.path(),
        &finished.name,
        &finished.archive,
        &finished.fragment,
    )?;
    if directory.exists() {
        fs::remove_dir_all(directory).map_err(|error| error.to_string())?;
    }
    fs::rename(new.path(), directory).map_err(|error| error.to_string())
}

/// Delete what is kept below `root` for this published release: its archive, and
/// a worktree that a failed archive write or a stop during its removal left.
pub fn forget(root: &Path, worktrees: &Worktrees<'_>, identity: &BuildIdentity<'_>) {
    forget_kept(root, identity);
    if let Err(error) = discard_finished(root, worktrees, identity.projection_commit) {
        eprintln!("release build: the kept worktree was not removed: {error}");
    }
}

/// Delete the archive kept below `root` for this release, if any.
fn forget_kept(root: &Path, identity: &BuildIdentity<'_>) {
    let directory = kept_directory(root, identity);
    if directory.exists()
        && let Err(error) = require_private(root)
            .and_then(|()| fs::remove_dir_all(&directory).map_err(|error| error.to_string()))
    {
        eprintln!("release build: {}: {error}", directory.display());
    }
}

fn package(
    worktree: &Path,
    binary: &Path,
    identity: &BuildIdentity<'_>,
) -> Result<BuiltArchive, String> {
    let output_dir = worktree.join("target/release-assets");
    let (name, fragment) = release_assets::package(&release_assets::PackageArguments {
        version: identity.version.to_owned(),
        tag: identity.tag.to_owned(),
        source_commit: identity.projection_commit.to_owned(),
        target: TARGET.to_owned(),
        binary: binary.to_path_buf(),
        license: worktree.join("LICENSE"),
        output_dir: output_dir.clone(),
    })?;
    let archive = fs::read(output_dir.join(&name)).map_err(|error| error.to_string())?;
    Ok(BuiltArchive {
        name,
        archive,
        fragment,
    })
}

fn build_arguments() -> Vec<&'static str> {
    let build = ["build", "--locked", "--release", "--package", "larch-cli"];
    [
        &build[..],
        &["--target", TARGET],
        &larch_core::durable::RELEASE_ARGUMENTS,
    ]
    .concat()
}

fn base_environment(ambient: impl Fn(&str) -> Option<OsString>) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = INHERITED
        .iter()
        .filter_map(|name| ambient(name).map(|value| (OsString::from(name), value)))
        .collect();
    for (name, value) in [
        ("SOURCE_DATE_EPOCH", "0"),
        ("MACOSX_DEPLOYMENT_TARGET", DEPLOYMENT_TARGET),
        ("CARGO_INCREMENTAL", "0"),
    ] {
        environment.push((name.into(), value.into()));
    }
    environment
}

/// Local directories that must not appear in the executable, each with its
/// neutral replacement. rustc and clang both apply the last match, so the more
/// specific directories follow the home directory.
fn local_roots(
    worktree: &Path,
    ambient: impl Fn(&str) -> Option<OsString>,
) -> Result<Vec<(String, &'static str)>, String> {
    let mut roots = Vec::new();
    for (name, replacement) in [
        ("HOME", "/build/home"),
        ("CARGO_HOME", "/build/cargo"),
        ("RUSTUP_HOME", "/build/rustup"),
    ] {
        if let Some(value) = ambient(name) {
            push_root(&mut roots, Path::new(&value), replacement)?;
        }
    }
    if roots.is_empty() {
        return Err("HOME is required to build release assets".to_owned());
    }
    push_root(&mut roots, worktree, "/build/larch")?;
    Ok(roots)
}

/// Record a directory under both its given and its resolved spelling.
fn push_root(
    roots: &mut Vec<(String, &'static str)>,
    directory: &Path,
    replacement: &'static str,
) -> Result<(), String> {
    let resolved = directory
        .canonicalize()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    for path in [directory, resolved.as_path()] {
        let text = path
            .to_str()
            .ok_or_else(|| "a local build path is not UTF-8".to_owned())?
            .trim_end_matches('/');
        if text.is_empty() || text.contains(char::is_whitespace) {
            return Err(format!("unsupported local build path: {text:?}"));
        }
        if !roots.iter().any(|(root, _)| root == text) {
            roots.push((text.to_owned(), replacement));
        }
    }
    Ok(())
}

fn commit_environment(identity: &BuildIdentity<'_>) -> [(OsString, OsString); 2] {
    [
        (
            "LARCH_RELEASE_PROJECTION_COMMIT".into(),
            identity.projection_commit.into(),
        ),
        (
            "LARCH_RELEASE_SOURCE_COMMIT".into(),
            identity.merged_commit.into(),
        ),
    ]
}

fn remap_environment(roots: &[(String, &'static str)]) -> [(OsString, OsString); 2] {
    let flags = |prefix: &str, separator: &str| {
        roots
            .iter()
            .map(|(root, replacement)| format!("{prefix}{root}={replacement}"))
            .collect::<Vec<_>>()
            .join(separator)
    };
    [
        (
            "CARGO_ENCODED_RUSTFLAGS".into(),
            flags("--remap-path-prefix=", "\u{1f}").into(),
        ),
        ("CFLAGS".into(), flags("-ffile-prefix-map=", " ").into()),
    ]
}

/// Read the minimum macOS version from `otool -l` output.
fn minimum_macos(load_commands: &str) -> Option<&str> {
    let mut found = false;
    for line in load_commands.lines() {
        let mut fields = line.split_ascii_whitespace();
        match (fields.next(), fields.next()) {
            (Some("cmd"), Some("LC_BUILD_VERSION" | "LC_VERSION_MIN_MACOSX")) => found = true,
            (Some("minos" | "version"), Some(version)) if found => return Some(version),
            _ => {}
        }
    }
    None
}

fn embedded_root<'a>(binary: &[u8], roots: &'a [(String, &'static str)]) -> Option<&'a str> {
    roots.iter().map(|(root, _)| root.as_str()).find(|root| {
        binary
            .windows(root.len())
            .any(|window| window == root.as_bytes())
    })
}

fn command(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Command {
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok cargo and the Apple toolchain are true external build products whose long uncapped output the bounded runner cannot carry
    command
        .args(arguments)
        .current_dir(worktree)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    command
}

/// Run `operate` and report how long it took.
pub fn timed<T, E>(label: &str, operate: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let start = Instant::now();
    let result = operate();
    let outcome = if result.is_ok() { "done" } else { "failed" };
    let seconds = start.elapsed().as_secs_f64();
    say(&format!("{label}: {outcome} after {seconds:.1} s"));
    result
}

/// Print one line. A closed stderr must not end a build that has a step running.
fn say(line: &str) {
    let _closed = writeln!(io::stderr(), "release build: {line}");
}

/// Run one `cargo` call with its output on stderr and report how long it took.
///
/// A failure or `cancellation` stops the call with every process below it. After
/// a cancellation, no call starts.
///
/// A call that a signal ended did not wait for its compilers. Those in process
/// groups of their own can no longer be found then, so its work is not reusable.
fn cargo(
    label: &str,
    worktree: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
    cancellation: &Cancellation,
) -> Result<(), BuildFailure> {
    if cancellation.is_cancelled() {
        return Err("the build was cancelled".to_owned().into());
    }
    say(&format!("{label}: started"));
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    timed(label, || {
        let call = || {
            #[cfg(test)]
            if let Some(answer) =
                crate::commands::answered(&command(worktree, "cargo", arguments, environment))
            {
                return answer.map(|output| ReleaseCargoEnd {
                    status: Ok(Some(output.status)),
                    stopped: Ok(()),
                });
            }
            runtime.block_on(run_release_cargo(
                worktree,
                arguments,
                environment,
                STOP_GRACE,
                cancellation,
            ))
        };
        let end = call().map_err(|error| format!("{label} could not start: {error}"))?;
        judged(label, end)
    })
}

/// What the end of a `cargo` call says of its work.
fn judged(label: &str, end: ReleaseCargoEnd) -> Result<(), BuildFailure> {
    let (message, reusable) = match end.status {
        Ok(Some(status)) if status.success() => return Ok(()),
        Ok(Some(status)) => (format!("{label} failed: {status}"), status.code().is_some()),
        Ok(None) => ("the build was cancelled".to_owned(), true),
        Err(error) => (format!("{label} failed: {error}"), false),
    };
    Err(match end.stopped {
        Ok(()) => BuildFailure { message, reusable },
        Err(error) => {
            BuildFailure::unusable(format!("{message}; {label} may still be running: {error}"))
        }
    })
}

/// Run one step with its output on stderr, which keeps stdout for result rows.
fn run(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Result<(), String> {
    let label = format!("{program} {}", arguments[0]);
    eprintln!("release build: {label}");
    let mut command = command(worktree, program, arguments, environment);
    let status = crate::commands::status(command.stdout(std::io::stderr()))
        .map_err(|error| format!("{label} could not start: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label} failed: {status}"))
    }
}

/// Whether a signal that asks a process to stop ended this one. A crash signal
/// does not count: a damaged input can cause it.
fn was_stopped(status: ExitStatus) -> bool {
    matches!(
        status.signal().map(Signal::try_from),
        Some(Ok(Signal::SIGHUP
            | Signal::SIGINT
            | Signal::SIGQUIT
            | Signal::SIGTERM
            | Signal::SIGKILL))
    )
}

/// Run one tool that reads the executable, and return what it prints. When the
/// tool refuses the file, the compiled work is unusable. A tool that was stopped
/// says nothing about the file.
fn capture(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Result<String, BuildFailure> {
    let mut command = command(worktree, program, arguments, environment);
    let output = crate::commands::output(command.stderr(Stdio::inherit()))
        .map_err(|error| format!("{program} could not start: {error}"))?;
    if !output.status.success() {
        return Err(BuildFailure {
            message: format!("{program} failed: {}", output.status),
            reusable: was_stopped(output.status),
        });
    }
    String::from_utf8(output.stdout)
        .map_err(|_| BuildFailure::unusable(format!("{program} output is not UTF-8")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::{answering, printed, words},
        release_worktree::tests::{Fixture, short_lock_waits},
    };
    use larch_core::HeldFile;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        os::unix::fs::{PermissionsExt as _, symlink},
        process::Output,
        rc::Rc,
    };

    const IDENTITY: BuildIdentity<'static> = BuildIdentity {
        version: "1.2.3",
        tag: "v1.2.3",
        projection_commit: "1111111111111111111111111111111111111111",
        merged_commit: "2222222222222222222222222222222222222222",
    };

    fn value<'a>(environment: &'a [(OsString, OsString)], name: &str) -> Option<&'a str> {
        environment
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.to_str())
    }

    /// A file that may run, and that no test does.
    fn executable_file(path: &Path) {
        fs::write(path, "an executable").expect("executable");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    /// How often `asked` has each program, by its file's name.
    fn count(calls: &RefCell<BTreeMap<String, usize>>, asked: &[Vec<String>]) {
        for words in asked {
            let name = words[0].rsplit('/').next().expect("a name").to_owned();
            *calls.borrow_mut().entry(name).or_default() += 1;
        }
    }

    /// The folder of a call of `program`.
    fn place(command: &Command) -> &Path {
        command.get_current_dir().expect("a folder")
    }

    #[test]
    fn a_cargo_call_never_starts_after_a_cancellation() {
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let (result, asked) = answering(
            |_| printed(0, ""),
            || cargo("compile", Path::new("/"), &[], &[], &cancellation),
        );
        assert_eq!(result, Err("the build was cancelled".to_owned().into()));
        assert_eq!(asked, Vec::<Vec<String>>::new());
    }

    /// `tests/release_cargo.rs` of `larch-adapters` has real calls that end so.
    #[test]
    fn only_a_call_that_ended_its_compilers_leaves_work_for_the_next_one() {
        let ended = |status, stopped| judged("compile", ReleaseCargoEnd { status, stopped });
        let status = |raw| Ok(Some(ExitStatus::from_raw(raw)));
        let failed = || std::io::Error::other("no such process");
        assert_eq!(ended(status(0), Ok(())), Ok(()));
        for (end, stopped, message, reusable) in [
            (
                status(3 << 8),
                Ok(()),
                "compile failed: exit status: 3",
                true,
            ),
            (
                status(101 << 8),
                Ok(()),
                "compile failed: exit status: 101",
                true,
            ),
            (
                status(9),
                Ok(()),
                "compile failed: signal: 9 (SIGKILL)",
                false,
            ),
            (
                Err(failed()),
                Ok(()),
                "compile failed: no such process",
                false,
            ),
            (Ok(None), Ok(()), "the build was cancelled", true),
            (
                Ok(None),
                Err(failed()),
                "the build was cancelled; compile may still be running: no such process",
                false,
            ),
        ] {
            let message = message.to_owned();
            assert_eq!(ended(end, stopped), Err(BuildFailure { message, reusable }));
        }
    }

    #[test]
    fn a_release_compiles_the_executable_and_starts_no_test() {
        let directory = tempfile::tempdir().expect("directory");
        let roots = [("/Users/someone".to_owned(), "/build/home")];
        // The early build has no identity yet; the build of the tag has one.
        for identity in [None, Some(&IDENTITY)] {
            let (result, asked) = answering(
                |_| printed(0, ""),
                || {
                    compile_release(
                        "release compile",
                        directory.path(),
                        identity,
                        &[],
                        &roots,
                        &Cancellation::new(),
                    )
                },
            );
            result.expect("compile");
            let wanted = format!(
                "cargo build --locked --release --package larch-cli --target {TARGET} {}",
                larch_core::durable::RELEASE_ARGUMENTS.join(" ")
            );
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].join(" "), wanted);
        }
    }

    #[test]
    fn the_build_environment_drops_ambient_flags_credentials_and_larch_state() {
        // Every variable is set, so only the allowlist can keep one out.
        let environment = base_environment(|name| Some(format!("ambient-{name}").into()));
        let names: Vec<&str> = environment
            .iter()
            .filter_map(|(name, _)| name.to_str())
            .collect();
        assert_eq!(
            names,
            [
                "PATH",
                "HOME",
                "USER",
                "LOGNAME",
                "LANG",
                "TMPDIR",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "SOURCE_DATE_EPOCH",
                "MACOSX_DEPLOYMENT_TARGET",
                "CARGO_INCREMENTAL",
            ]
        );
        assert_eq!(
            value(&environment, "MACOSX_DEPLOYMENT_TARGET"),
            Some("11.0")
        );

        let command = command(Path::new("/"), "cargo", &["build"], &environment);
        assert_eq!(command.get_envs().count(), names.len());
    }

    #[test]
    fn the_release_build_stamps_both_commits_and_remaps_every_local_root() {
        let home = tempfile::tempdir().expect("home");
        let worktree = tempfile::tempdir().expect("worktree");
        let ambient = |name: &str| (name == "HOME").then(|| home.path().as_os_str().to_owned());
        let roots = local_roots(worktree.path(), ambient).expect("roots");
        let mut environment = Vec::from(remap_environment(&roots));
        environment.extend(commit_environment(&IDENTITY));
        assert_eq!(
            value(&environment, "LARCH_RELEASE_PROJECTION_COMMIT"),
            Some(IDENTITY.projection_commit)
        );
        assert_eq!(
            value(&environment, "LARCH_RELEASE_SOURCE_COMMIT"),
            Some(IDENTITY.merged_commit)
        );
        let rust = value(&environment, "CARGO_ENCODED_RUSTFLAGS").expect("rust flags");
        let c = value(&environment, "CFLAGS").expect("C flags");
        for (directory, replacement) in [
            (home.path(), "/build/home"),
            (worktree.path(), "/build/larch"),
        ] {
            for spelling in [
                directory.to_owned(),
                directory.canonicalize().expect("path"),
            ] {
                let mapping = format!("{}={replacement}", spelling.display());
                assert!(rust.contains(&format!("--remap-path-prefix={mapping}")));
                assert!(c.contains(&format!("-ffile-prefix-map={mapping}")));
            }
        }
        local_roots(worktree.path(), |_| None).expect_err("HOME is required");
    }

    #[test]
    fn a_finished_archive_is_reused_only_for_its_own_commit_and_unchanged() {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path().join("cache");
        let binary = directory.path().join("larch");
        executable_file(&binary);
        fs::write(directory.path().join("LICENSE"), "license\n").expect("license");
        let builds = Cell::new(0);
        let get = |identity: &BuildIdentity<'_>| {
            let built = kept_or_built(&root, identity, b"license\n", || {
                builds.set(builds.get() + 1);
                let packaged = || package(directory.path(), &binary, identity);
                let (built, asked) = answering(|_| printed(0, "larch 1.2.3\n"), packaged);
                let binary = binary.canonicalize().expect("executable");
                assert_eq!(asked, [[binary.to_str().expect("text"), "--version"]]);
                built
            })
            .expect("archive")
            .0;
            (built.name, built.archive, built.fragment)
        };
        let first = get(&IDENTITY);
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 1);

        // The kept bytes no longer match their digest.
        let kept = kept_directory(&root, &IDENTITY).join(&first.0);
        fs::write(&kept, b"other").expect("damage");
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 2);

        // The tag moved to another commit.
        let retagged = BuildIdentity {
            projection_commit: IDENTITY.merged_commit,
            ..IDENTITY
        };
        assert_ne!(get(&retagged).2, first.2);
        assert_eq!(builds.get(), 3);
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 3);

        forget_kept(&root, &retagged);
        get(&retagged);
        assert_eq!(builds.get(), 4);

        // A failed build keeps nothing.
        forget_kept(&root, &IDENTITY);
        kept_or_built(&root, &IDENTITY, b"license\n", || {
            Err("cargo build failed".to_owned())
        })
        .err()
        .expect("failure");
        assert!(!kept_directory(&root, &IDENTITY).exists());
    }

    #[test]
    fn a_build_that_fails_after_the_compile_is_continued_by_the_next_call() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let identity = BuildIdentity {
            projection_commit: &fixture.tagged,
            merged_commit: &fixture.merged,
            ..IDENTITY
        };
        // This `cargo` compiles only what is not there, as the real one does.
        let log = fixture.directory.path().join("compiled");
        let at = log.clone();
        let tools = move |command: &Command| {
            if command.get_program() != "cargo" {
                assert!(words(command)[0].ends_with("/target/larch"));
                return printed(0, "larch 1.2.3\n");
            }
            let worktree = place(command).canonicalize().expect("worktree");
            let binary = worktree.join("target/larch");
            if !binary.exists() {
                fs::create_dir_all(worktree.join("target")).expect("target");
                executable_file(&binary);
                let before = fs::read_to_string(&at).unwrap_or_default();
                fs::write(&at, format!("{before}{}\n", worktree.display())).expect("compiled");
            }
            printed(0, "")
        };
        let cargo = |worktree: &Path| {
            compile_release(
                "release compile",
                worktree,
                Some(&identity),
                &[],
                &[],
                &fixture.cancellation,
            )
        };
        let compiled = || {
            fs::read_to_string(&log)
                .expect("compiled")
                .lines()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        };
        let calls = RefCell::default();
        let call = |check: Result<(), String>| {
            let made = || {
                archive(
                    &root,
                    &worktrees,
                    &identity,
                    b"license\n",
                    cargo,
                    |worktree| {
                        cargo(worktree)?;
                        check?;
                        Ok(package(
                            worktree,
                            &worktree.join("target/larch"),
                            &identity,
                        )?)
                    },
                    |_| Err("nothing else builds".to_owned()),
                )
            };
            let (made, asked) = answering(tools.clone(), made);
            count(&calls, &asked);
            made
        };

        let failure = || Err("codesign failed".to_owned());
        assert_eq!(call(failure()).err(), Some("codesign failed".to_owned()));
        let kept = fixture.worktree().canonicalize().expect("kept worktree");
        assert_eq!(call(failure()).err(), Some("codesign failed".to_owned()));

        // An archive that cannot be kept leaves the compiled work for the next call.
        let obstacle = kept_directory(&root, &identity);
        fs::write(&obstacle, "not a directory").expect("obstacle");
        call(Ok(())).expect("archive");
        assert!(kept.exists());
        fs::remove_file(&obstacle).expect("remove");
        call(Ok(())).expect("archive");
        assert_eq!(compiled(), std::slice::from_ref(&kept));
        assert!(!kept.exists());

        // The archive is all that a success leaves.
        assert!(kept_directory(&root, &identity).exists());
        fixture.wait_until_unlocked();
        forget(&root, &worktrees, &identity);
        fixture.assert_nothing_left();

        // A kept worktree that another process holds is never shared.
        call(failure()).err().expect("failure");
        let held = HeldFile::lock(fs::File::open(root.join("lock")).expect("lock")).expect("held");
        short_lock_waits(true);
        let refused = call(Ok(())).err();
        short_lock_waits(false);
        assert_eq!(refused, Some("nothing else builds".to_owned()));
        assert_eq!(compiled().len(), 2);
        forget(&root, &worktrees, &identity);
        assert!(fixture.worktree().exists());
        drop(held);

        // The publication of that release removes what a failed archive write left.
        fixture.wait_until_unlocked();
        forget(&root, &worktrees, &identity);
        fixture.assert_nothing_left();
        // Each compile that is there is proven usable by a call of its own.
        let calls = calls.into_inner().into_iter().collect::<Vec<_>>();
        let wanted = [("cargo".to_owned(), 8), ("larch".to_owned(), 2)];
        assert_eq!(calls, wanted);
    }

    /// A `cargo` that compiles `executable`, whose lines are its architecture and
    /// oldest macOS, and tools that read it, of which `signal` ends `otool`.
    /// Nothing can be signed.
    fn scripted_tools(
        executable: Rc<RefCell<&'static str>>,
        signal: Rc<Cell<Option<Signal>>>,
    ) -> impl Fn(&Command) -> io::Result<Output> + Clone {
        move |command| {
            let words = words(command);
            let built = |path: &str| fs::read_to_string(path).expect("the executable");
            match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                // It succeeds without replacing an executable that is there.
                ["cargo", ..] => {
                    let folder = place(command).join("target").join(TARGET).join("release");
                    fs::create_dir_all(&folder).expect("folder");
                    if !folder.join("larch").exists() {
                        fs::write(folder.join("larch"), *executable.borrow()).expect("larch");
                    }
                    printed(0, "")
                }
                ["lipo", "-archs", path] => match built(path).lines().next() {
                    Some("damaged") => printed(1, ""),
                    kind => printed(0, &format!("{}\n", kind.expect("a line"))),
                },
                ["otool", "-l", path] => {
                    let text = built(path);
                    let oldest = text.lines().nth(1).expect("a line");
                    let Some(signal) = signal.get() else {
                        return printed(0, &format!("cmd LC_BUILD_VERSION\nminos {oldest}\n"));
                    };
                    let mut output = printed(0, "")?;
                    output.status = ExitStatus::from_raw(signal as i32);
                    Ok(output)
                }
                ["codesign", ..] => printed(1, ""),
                _ => panic!("no answer to {words:?}"),
            }
        }
    }

    #[test]
    fn only_a_failure_that_says_nothing_against_the_executable_keeps_the_work() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let identity = BuildIdentity {
            projection_commit: &fixture.tagged,
            merged_commit: &fixture.merged,
            ..IDENTITY
        };
        let executable = Rc::new(RefCell::new(""));
        let signal = Rc::new(Cell::new(None));
        let tools = scripted_tools(executable.clone(), signal.clone());
        let roots = [("/Users/someone".to_owned(), "/build/home")];
        let compile = |worktree: &Path| {
            compile_release(
                "release compile",
                worktree,
                Some(&identity),
                &[],
                &roots,
                &fixture.cancellation,
            )
        };
        let calls = RefCell::default();
        let call = || {
            let made = || {
                archive(
                    &root,
                    &worktrees,
                    &identity,
                    b"license\n",
                    compile,
                    |worktree| {
                        compile(worktree)?;
                        check_and_package(worktree, &identity, &[], &roots)
                    },
                    |_| Err("nothing else builds".to_owned()),
                )
            };
            let (made, asked) = answering(tools.clone(), made);
            count(&calls, &asked);
            made.err().expect("failure")
        };
        for (text, failure) in [
            ("damaged\n11.0\n", "lipo failed"),
            ("x86_64\n11.0\n", "architecture is x86_64"),
            ("arm64\n12.0\n", "does not target macOS"),
            ("arm64\n11.0\n/Users/someone/src\n", "embeds the local path"),
        ] {
            executable.replace(text);
            let message = call();
            assert!(message.contains(failure), "{message}");
            fixture.assert_nothing_left();
        }

        // A tool that crashed on the executable counts as a refusal.
        executable.replace("arm64\n11.0\n");
        signal.set(Some(Signal::SIGSEGV));
        let message = call();
        assert!(message.contains("otool failed: signal"), "{message}");
        fixture.assert_nothing_left();

        // A tool that was stopped does not, and a retry uses the same work.
        let mut stopped = None;
        for stop in [Signal::SIGTERM, Signal::SIGKILL, Signal::SIGINT] {
            signal.set(Some(stop));
            let message = call();
            assert!(message.contains("otool failed: signal"), "{message}");
            let worktree = fixture.worktree();
            assert_eq!(*stopped.get_or_insert_with(|| worktree.clone()), worktree);
        }
        signal.set(None);
        let message = call();
        assert!(message.contains("codesign --force failed"), "{message}");
        let worktree = fixture.worktree();
        assert_eq!(stopped.as_ref(), Some(&worktree));
        assert!(worktree.with_file_name("ready").is_file());

        let calls = calls.borrow().clone().into_iter().collect::<Vec<_>>();
        let wanted = [("cargo", 12), ("codesign", 1), ("lipo", 9), ("otool", 7)];
        assert_eq!(calls, wanted.map(|(name, times)| (name.to_owned(), times)));

        // A tool that cannot start says nothing about the executable either.
        let (result, _) = answering(
            |_| Err(io::ErrorKind::NotFound.into()),
            || check_and_package(&worktree, &identity, &[], &roots),
        );
        let failure = result.err().expect("failure");
        assert!(failure.message.contains("lipo could not start"));
        assert!(failure.reusable);
    }

    #[test]
    fn nothing_is_read_written_or_deleted_through_a_linked_cache_directory() {
        let directory = tempfile::tempdir().expect("directory");
        let elsewhere = directory.path().join("elsewhere");
        let foreign = kept_directory(&elsewhere, &IDENTITY).join("file");
        fs::create_dir_all(foreign.parent().expect("parent")).expect("foreign directory");
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).expect("mode");
        fs::write(&foreign, "foreign").expect("foreign file");
        let root = directory.path().join("cache");
        symlink(&elsewhere, &root).expect("link");
        let archive = kept_or_built(&root, &IDENTITY, b"license\n", || {
            Ok(BuiltArchive {
                name: "larch.tar.gz".to_owned(),
                archive: b"archive".to_vec(),
                fragment: "fragment".to_owned(),
            })
        });
        let (archive, kept) = archive.expect("archive");
        assert_eq!(archive.archive, b"archive");
        assert!(!kept);
        forget_kept(&root, &IDENTITY);
        assert_eq!(fs::read(&foreign).expect("foreign file"), b"foreign");
        assert_eq!(fs::read_dir(&elsewhere).expect("directory").count(), 1);
    }

    #[test]
    fn an_executable_that_embeds_a_local_root_is_found() {
        let roots = vec![("/Users/someone".to_owned(), "/build/home")];
        assert_eq!(
            embedded_root(b"\0panic at /Users/someone/src\0", &roots),
            Some("/Users/someone")
        );
        assert_eq!(embedded_root(b"\0/build/home/src\0", &roots), None);
    }

    #[test]
    fn minimum_macos_reads_only_the_version_load_command() {
        let output = "  cmd LC_SOURCE_VERSION\n version 9.9\n  cmd LC_BUILD_VERSION\n cmdsize 32\n platform 1\n minos 11.0\n sdk 26.0\n";
        assert_eq!(minimum_macos(output), Some("11.0"));
        assert_eq!(minimum_macos("  cmd LC_UUID\n version 9.9\n"), None);
    }
}
