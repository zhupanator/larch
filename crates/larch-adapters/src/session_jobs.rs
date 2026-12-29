//! The registered background jobs of a session directory, and the claim its
//! removal needs (#9936).
//!
//! A job's row outlives its session directory: once the directory is gone, the
//! row can never be recovered. So a directory is removed only while no launch is
//! under way and the registry shows that no job of it is left.

use crate::{
    SystemProcessIdentityHost,
    bgjob_recovery::{RecoveryRequest, recover_abandoned_entry},
};
use larch_core::{
    LaunchGate, ProcessIdentityHost as _, RegistryEntry, RegistryRow, iter_entries_at, patience,
    private_registry_file, private_registry_root, read_row,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const REMOVAL_CALLER: &str = "session-removal";
/// How long a removal works on one abandoned job. A job with a longer grace
/// stays registered, and the directory with it, for a later attempt.
const RECOVERY_LIMIT: Duration = Duration::from_secs(10);
/// How long a removal waits for launches under way.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);

/// Have the registry to oneself to remove `target`: every abandoned job in it is
/// recovered first, and no job can start until the gate is dropped.
///
/// # Errors
///
/// Why `target` must stay: a job in it is registered still, one is being
/// started, or the registry can't show every job.
///
/// # Panics
/// When a probe does.
pub fn claim_removal(target: &Path, registry_root: &Path) -> Result<LaunchGate, String> {
    // The probes make a runtime, and a caller may be on one.
    thread::scope(|scope| {
        scope
            .spawn(|| claim_removal_here(target, registry_root))
            .join()
    })
    .expect("the job probes")
}

fn claim_removal_here(target: &Path, registry_root: &Path) -> Result<LaunchGate, String> {
    private_registry_root(registry_root).map_err(|error| error.to_string())?;
    let host = SystemProcessIdentityHost::new();
    for (path, entry) in registered_in(target, registry_root) {
        // A job that is not recovered keeps its row, which refuses below.
        let _ = recover_abandoned_entry(
            &host,
            &path,
            &entry,
            RecoveryRequest {
                caller: REMOVAL_CALLER,
                context: REMOVAL_CALLER,
                until: Some(host.monotonic_now() + RECOVERY_LIMIT),
            },
        );
    }
    let gate = LaunchGate::removal(registry_root, patience(LAUNCH_WAIT))
        .map_err(|error| error.to_string())?
        .ok_or("a background job is being started")?;
    // The one look that decides: what the first pass could not read refuses here.
    if let Some((_, entry)) = every_job_in(target, registry_root)?.first() {
        return Err(format!(
            "background job {} (pid {}) is still registered",
            entry.step, entry.child.pid
        ));
    }
    Ok(gate)
}

/// The readable rows of the jobs whose tmpdir is `target` or lies in it. What
/// else there may be, [`unread_under`] tells.
#[must_use]
pub fn registered_in(target: &Path, registry_root: &Path) -> Vec<(PathBuf, RegistryEntry)> {
    let target = canonical(target);
    iter_entries_at(registry_root)
        .into_iter()
        .filter_map(|(path, entry)| Some((path, entry?)))
        .filter(|(_, entry)| canonical(&entry.tmpdir).starts_with(&target))
        .collect()
}

/// `path` with its links resolved, also when only a parent of it is left.
#[must_use]
pub fn canonical(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canonical(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Why the registry can't show every job of `tmpdir` (#9777): it is there but
/// can't be read or trusted, or a registration that may be of `tmpdir` can't be.
#[must_use]
pub fn unread_under(tmpdir: &Path, registry_root: &Path) -> Option<String> {
    every_job_in(tmpdir, registry_root).err()
}

/// Every job whose tmpdir is `target` or lies in it, by one look at each row.
///
/// # Errors
///
/// Why there may be more: the registry can't be read whole or trusted, or a
/// row that doesn't show another directory can't be.
fn every_job_in(
    target: &Path,
    registry_root: &Path,
) -> Result<Vec<(PathBuf, RegistryEntry)>, String> {
    let unread = |path: &Path, why: &str| Err(format!("{}: {why}", path.display()));
    let entries = match fs::read_dir(registry_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return unread(registry_root, &error.to_string()),
    };
    private_registry_root(registry_root).map_err(|error| error.to_string())?;
    let within = canonical(target);
    let mut jobs = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => return unread(registry_root, &error.to_string()),
        };
        if path.extension().is_none_or(|extension| extension != "env") {
            continue;
        }
        match read_row(&path) {
            RegistryRow::Missing => {}
            RegistryRow::Present(entry) => {
                if canonical(&entry.tmpdir).starts_with(&within) {
                    jobs.push((path, *entry));
                }
            }
            RegistryRow::Unreadable => match unparsed_text(&path) {
                Ok(text) if names_elsewhere(&text, target) => {}
                Ok(_) => return unread(&path, "not a job's registration"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return unread(&path, &error.to_string()),
            },
        }
    }
    jobs.sort_by(|(one, _), (other, _)| one.cmp(other));
    Ok(jobs)
}

/// The text of a registration that doesn't parse.
///
/// # Errors
///
/// It is gone by now, can't be read, or another account could have written it.
fn unparsed_text(path: &Path) -> io::Result<String> {
    private_registry_file(&fs::symlink_metadata(path)?).map_err(io::Error::other)?;
    fs::read_to_string(path)
}

/// Whether a registration that doesn't parse still says it is of no directory
/// in `tmpdir`: its `TMPDIR` row is whole and names another one that is there,
/// or one that is gone, whose rows outlive it.
fn names_elsewhere(text: &str, tmpdir: &Path) -> bool {
    let named = text
        .split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n'))
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .map(Path::new)
        .filter(|named| named.is_absolute() && *named != tmpdir);
    let Some(named) = named else { return false };
    match fs::canonicalize(named) {
        Ok(named) => {
            named.is_dir()
                && fs::canonicalize(tmpdir).is_ok_and(|tmpdir| !named.starts_with(tmpdir))
        }
        Err(error) => {
            error.kind() == io::ErrorKind::NotFound
                && !canonical(named).starts_with(canonical(tmpdir))
        }
    }
}
