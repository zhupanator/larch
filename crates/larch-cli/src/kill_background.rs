//! `session kill-background-processes` command boundary.

use crate::bgjob_commands::{JobStop, is_own_job, stop_jobs_under};
use larch_adapters::{SystemProcessIdentityHost, session_jobs::jobs_in};
use larch_core::{
    IMPLEMENT_TMPDIR_PREFIX, cleanup_cache_sessions_root, daemon_liveness, processes_naming,
    registry_root,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::Write as _,
    path::{Component, Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

const STOP_CALLER: &str = "session kill-background-processes";
const STOP_REASON: &str = "session-cleanup";
/// How long a stopped job's daemon may take to record the end and drop its row.
const DAEMON_END_WAIT: Duration = Duration::from_secs(15);
const DAEMON_END_POLL: Duration = Duration::from_millis(100);

/// What each kind of session directory has: a name prefix and, with it, one of
/// the regular files its setup writes.
const DESIGN_MARKERS: &[&str] = &["source-env.sh"];
const IMPLEMENT_MARKERS: &[&str] = &["session-id", ".larch-keepalive"];

/// What ending a session's background jobs came to.
pub struct SessionJobsEnd {
    /// Whether a job of the session was running and is gone now.
    pub stopped: bool,
    /// What was left alone or could not be shown, for the operator. A process
    /// is named by its PID alone, since its arguments may hold anything.
    pub notes: Vec<String>,
}

/// Stop the registered jobs of the session directory `tmpdir` and wait for
/// their daemons to record it. Every other process that names the directory is
/// reported and left running (#9936).
pub fn end_session_jobs(tmpdir: &Path) -> SessionJobsEnd {
    let mut end = SessionJobsEnd {
        stopped: false,
        notes: Vec::new(),
    };
    let host = SystemProcessIdentityHost::new();
    match registry_root() {
        Err(error) => end.notes.push(error.to_string()),
        Ok(registry) => {
            for (step, stop) in
                stop_jobs_under(tmpdir, &registry, None, (STOP_CALLER, STOP_REASON), |_| {
                    false
                })
            {
                match stop {
                    JobStop::Stopped => end.stopped = true,
                    JobStop::Unanswered(group) => end.notes.push(format!(
                        "background job {step}: process group {group} is not proven gone"
                    )),
                    JobStop::NotAsked(why) => end
                        .notes
                        .push(format!("background job {step}: not signaled: {why}")),
                    JobStop::Unread(why) => end.notes.push(format!(
                        "a background job may be left, since its registration can't be read: {why}"
                    )),
                }
            }
            let deadline = Instant::now() + DAEMON_END_WAIT;
            while jobs_in(tmpdir, &registry)
                .jobs
                .iter()
                .any(|(_, entry)| !is_own_job(entry) && !daemon_liveness(&host, entry).gone)
                && Instant::now() < deadline
            {
                thread::sleep(DAEMON_END_POLL);
            }
        }
    }
    match processes_naming(&host, &tmpdir.to_string_lossy()) {
        None => end.notes.push(
            "the process scan was incomplete, so other processes may name the session directory"
                .to_owned(),
        ),
        Some(others) if !others.is_empty() => {
            let others: Vec<String> = others.iter().map(ToString::to_string).collect();
            end.notes.push(format!(
                "not signaled, since larch did not register them: processes {} name the session directory",
                others.join(" ")
            ));
        }
        Some(_) => {}
    }
    end
}

/// Run the Rust-owned `session kill-background-processes` command.
pub fn kill_background_processes(arguments: &[OsString]) -> ExitCode {
    match parse_arguments(arguments) {
        ParseOutcome::Help => {
            println!(
                "Usage: session kill-background-processes (--design-tmpdir PATH | --implement-tmpdir PATH)"
            );
            ExitCode::SUCCESS
        }
        ParseOutcome::Error(message) => error(&message),
        ParseOutcome::Ok { kind, value } => {
            let resolved = match validate_kill_tmpdir_path(&value, kind) {
                Ok(path) => path,
                Err(message) => return error(&message),
            };
            if let Err(message) = validate_session_directory(&resolved, kind) {
                return error(&message);
            }
            let end = end_session_jobs(&resolved);
            for note in &end.notes {
                eprintln!("{STOP_CALLER}: {note}");
            }
            if writeln!(
                std::io::stdout(),
                "KILLED={}",
                if end.stopped { "true" } else { "false" }
            )
            .is_err()
            {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TmpdirKind {
    Design,
    Implement,
}

enum ParseOutcome {
    Help,
    Error(String),
    Ok { kind: TmpdirKind, value: String },
}

fn parse_arguments(arguments: &[OsString]) -> ParseOutcome {
    let mut design_tmpdir = String::new();
    let mut implement_tmpdir = String::new();
    let mut index = 0;
    while index < arguments.len() {
        let Some(arg) = arguments[index].to_str() else {
            return ParseOutcome::Error(format!(
                "unknown argument: {}",
                arguments[index].to_string_lossy()
            ));
        };
        match arg {
            "--design-tmpdir" => {
                index += 1;
                let Some(value) = arguments.get(index).and_then(|value| value.to_str()) else {
                    return ParseOutcome::Error("--design-tmpdir requires a value".to_owned());
                };
                value.clone_into(&mut design_tmpdir);
            }
            "--implement-tmpdir" => {
                index += 1;
                let Some(value) = arguments.get(index).and_then(|value| value.to_str()) else {
                    return ParseOutcome::Error("--implement-tmpdir requires a value".to_owned());
                };
                value.clone_into(&mut implement_tmpdir);
            }
            "-h" | "--help" => return ParseOutcome::Help,
            other => return ParseOutcome::Error(format!("unknown argument: {other}")),
        }
        index += 1;
    }
    if !design_tmpdir.is_empty() && !implement_tmpdir.is_empty() {
        return ParseOutcome::Error(
            "pass only one of --design-tmpdir or --implement-tmpdir".to_owned(),
        );
    }
    if !implement_tmpdir.is_empty() {
        return ParseOutcome::Ok {
            kind: TmpdirKind::Implement,
            value: implement_tmpdir,
        };
    }
    ParseOutcome::Ok {
        kind: TmpdirKind::Design,
        value: design_tmpdir,
    }
}

fn validate_kill_tmpdir_path(raw: &str, kind: TmpdirKind) -> Result<PathBuf, String> {
    let label = match kind {
        TmpdirKind::Design => "design-tmpdir",
        TmpdirKind::Implement => "implement-tmpdir",
    };
    if raw.is_empty() {
        return Err(format!("--{label} is required"));
    }
    if raw.contains('\n') || raw.contains('\r') {
        return Err(format!(
            "{label}: path must not contain newline or carriage return"
        ));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(format!("--{label} must be an absolute path"));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("--{label} must not contain '..' segments"));
    }
    validate_design_tmpdir_allowlist(raw, label)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(format!("{label} must not be a symlink"));
        }
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(format!("{label} must be a directory")),
        Err(_) => return Err(format!("{label} must exist and be a directory")),
    }
    let resolved = path
        .canonicalize()
        .map_err(|_| format!("{label} resolution failed"))?;
    if !resolved.is_dir() {
        return Err(format!("{label} must exist and be a directory"));
    }
    Ok(resolved)
}

/// Refuse a directory that is no session's own, a shared temporary root above
/// all: it must have the name and a marker of its kind.
fn validate_session_directory(resolved: &Path, kind: TmpdirKind) -> Result<(), String> {
    let (label, prefix, markers) = match kind {
        TmpdirKind::Design => ("design-tmpdir", "claude-design-", DESIGN_MARKERS),
        TmpdirKind::Implement => (
            "implement-tmpdir",
            IMPLEMENT_TMPDIR_PREFIX,
            IMPLEMENT_MARKERS,
        ),
    };
    if allowed_prefixes().contains(&canonical_prefix(resolved)) {
        return Err(format!("{label} must not be a shared root"));
    }
    if !resolved
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with(prefix))
    {
        return Err(format!("{label} basename must start with {prefix}"));
    }
    // `symlink_metadata` calls a link no file.
    let is_marked = markers.iter().any(|marker| {
        fs::symlink_metadata(resolved.join(marker)).is_ok_and(|metadata| metadata.is_file())
    });
    if is_marked {
        Ok(())
    } else {
        Err(format!(
            "{label} missing regular {} marker",
            markers.join(" or ")
        ))
    }
}

/// The roots that session directories lie in, each ending in a slash.
fn allowed_prefixes() -> [String; 3] {
    [
        canonical_prefix(&cleanup_cache_sessions_root(
            env::var_os("XDG_CACHE_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
        )),
        env::var_os("TMPDIR").map_or_default(|value| canonical_prefix(Path::new(&value))),
        canonical_prefix(Path::new("/tmp")),
    ]
}

fn validate_design_tmpdir_allowlist(candidate: &str, label: &str) -> Result<(), String> {
    if candidate.contains('\n') || candidate.contains('\r') {
        return Err(format!(
            "{label}: path must not contain newline or carriage return"
        ));
    }
    if !candidate.starts_with('/') {
        return Err(format!("Invalid --{label}: must be an absolute path"));
    }
    let segments = candidate
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    if segments
        .iter()
        .any(|segment| *segment == "." || *segment == "..")
    {
        return Err(format!(
            "{label}: path must not contain '.' or '..' segments"
        ));
    }
    let path = Path::new(candidate);
    let resolved = if path.exists() {
        if path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
            && !path.is_dir()
        {
            return Err(format!("{label}: leaf symlink must resolve to a directory"));
        }
        if !path.is_dir() {
            return Err(format!("{label}: path must name a directory"));
        }
        path.canonicalize().map_err(|_| {
            if path
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                format!("{label}: leaf symlink must resolve to a directory")
            } else {
                format!("{label}: parent resolution failed")
            }
        })?
    } else {
        let (ancestor, tail) = split_ancestor_tail(candidate);
        let resolved_ancestor = Path::new(&ancestor)
            .canonicalize()
            .map_err(|_| format!("{label}: parent resolution failed"))?;
        if tail.is_empty() {
            resolved_ancestor
        } else {
            resolved_ancestor.join(tail)
        }
    };
    let allow = allowed_prefixes();
    let resolved_cmp = format!("{}/", resolved.display().to_string().trim_end_matches('/'));
    if !allow
        .iter()
        .any(|prefix| !prefix.is_empty() && resolved_cmp.starts_with(prefix))
    {
        return Err(format!(
            "{label}: path not under allowlist after resolution: {}",
            resolved.display()
        ));
    }
    Ok(())
}

fn split_ancestor_tail(candidate: &str) -> (String, String) {
    let path = Path::new(candidate);
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => (
            parent.display().to_string(),
            path.file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned()),
        ),
        _ => (candidate.to_owned(), String::new()),
    }
}

fn canonical_prefix(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    format!("{}/", resolved.display().to_string().trim_end_matches('/'))
}

fn error(message: &str) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "ERROR={message}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::{TmpdirKind, validate_session_directory};
    use std::{fs, path::Path};

    #[test]
    fn the_shared_tmp_root_is_no_session_directory() {
        let shared = fs::canonicalize("/tmp").expect("/tmp");
        for kind in [TmpdirKind::Design, TmpdirKind::Implement] {
            let refused = validate_session_directory(Path::new(&shared), kind);
            assert!(refused.is_err_and(|error| error.ends_with("must not be a shared root")));
        }
    }
}
