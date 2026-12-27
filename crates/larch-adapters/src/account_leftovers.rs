//! What a login under way has started, kept where the next command finds it.
//!
//! A login's temporary files are all under one private directory, with one
//! record for each process it started. So a command after one that was killed
//! stops the processes that are still the recorded ones, and deletes the rest.

use crate::{
    SystemProcessIdentityHost, TemporaryRoot, account_files::private_directories,
    atomic_write_utf8_in,
};
use larch_core::{
    ProcessIdentityValidationPolicy, RecordedProcessIdentity, read_stable_process_identity,
    terminate_validated_process_group_and_confirm,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const PROCESS: &str = "process-";
/// Beside the directory: a deletion must not take what was signaled with it.
const KILL_LOG: &str = "account-login-kill.log.jsonl";
const DELETION: Duration = Duration::from_secs(2);

/// Ask or signal processes from a thread of its own: the host runs its probes
/// in a runtime, which the caller's runtime allows on none of its threads.
fn apart<T: Send>(run: impl FnOnce(&SystemProcessIdentityHost) -> T + Send) -> io::Result<T> {
    thread::scope(|scope| {
        scope
            .spawn(|| run(&SystemProcessIdentityHost::new()))
            .join()
            .map_err(|_| io::Error::other("the process probe failed"))
    })
}

/// The private directory of the login under way. The caller holds the lock
/// that lets one login run at a time.
#[derive(Clone, Debug)]
pub struct LoginRecord(PathBuf);

impl LoginRecord {
    /// The record in the state directory `state`.
    #[must_use]
    pub fn of(state: &Path) -> Self {
        Self(state.join("account-login"))
    }

    /// A new private directory of this login.
    pub(crate) fn directory(&self, prefix: &str) -> io::Result<PathBuf> {
        use std::os::unix::fs::PermissionsExt as _;
        private_directories(&self.0)?;
        tempfile::Builder::new()
            .prefix(prefix)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&self.0)
            .map(tempfile::TempDir::keep)
    }

    /// Record the leader of a process group that was just started. One that
    /// has ended already leaves nothing to record.
    pub(crate) fn started(&self, pid: u32) -> io::Result<()> {
        let pid = i32::try_from(pid).map_err(io::Error::other)?;
        let identity = apart(|host| read_stable_process_identity(host, pid, "", true))?;
        let Some(identity) = identity else {
            return Ok(());
        };
        private_directories(&self.0)?;
        let root = TemporaryRoot::resolve(Some(&self.0)).map_err(io::Error::other)?;
        let path = root.path().join(format!("{PROCESS}{pid}.json"));
        let text = serde_json::to_string(&identity)?;
        atomic_write_utf8_in(&root, &path, &text, true, 0o600).map_err(io::Error::other)
    }

    /// Stop what is still running of an earlier login, and delete its files.
    ///
    /// # Errors
    ///
    /// Returns when that can't be done or told; the record stays for the next
    /// command.
    pub fn clear(&self) -> Result<(), String> {
        let failed =
            |error: &io::Error| format!("an earlier sign-in can't be cleared: {}", error.kind());
        let entries = match fs::read_dir(&self.0) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries.map_err(|error| failed(&error))?,
        };
        for entry in entries {
            let entry = entry.map_err(|error| failed(&error))?;
            if entry.file_name().to_string_lossy().starts_with(PROCESS) {
                let text = fs::read_to_string(entry.path()).map_err(|error| failed(&error))?;
                // One that can't be read names no process that may be stopped.
                if let Ok(recorded) = serde_json::from_str(&text) {
                    self.stop(&recorded)?;
                }
            }
        }
        // A helper of the browser may write its last file while we delete.
        let until = Instant::now() + DELETION;
        loop {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) if Instant::now() > until => return Err(failed(&error)),
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn stop(&self, recorded: &RecordedProcessIdentity) -> Result<(), String> {
        let log = self.0.with_file_name(KILL_LOG);
        let stopped = apart(|host| {
            terminate_validated_process_group_and_confirm(
                host,
                recorded,
                // The command may have become another program by `exec`.
                ProcessIdentityValidationPolicy::AllowCommandTransition,
                Some(&log),
                "larch accounts",
                "a sign-in ended without stopping it",
            )
        })
        .map_err(|error| error.to_string())?;
        if stopped.terminated || stopped.validation.proves_gone(recorded) {
            Ok(())
        } else {
            Err(format!(
                "a program of an earlier sign-in, process {}, can't be stopped: {}",
                recorded.pid, stopped.reason
            ))
        }
    }
}
