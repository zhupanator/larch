//! Who may change one job's registry slot, and who may launch at all (#9936).
//!
//! A slot is one run and step. Its [`SlotLock`] is an advisory lock on
//! `<run>-<step>.lock` beside the row. A start holds it from before it looks at
//! the slot and hands the same open lock to the daemon, which keeps it until it
//! has acknowledged: a launcher that dies in between frees nothing. Later the
//! daemon takes it for each heartbeat, publication and unlink, and a recovery
//! for its whole run, so the look at the row's owner and the change after it
//! can't be parted by another owner.
//!
//! The [`LaunchGate`] is one lock for the whole registry: launches share it, and
//! the removal of a session directory has it alone, so no job can start in a
//! directory that is being checked and removed. A daemon's supervisor shares it
//! too for its last write, which the job's row no longer covers (#10010).

use crate::HeldFile;

use super::{
    BgjobError, RegistryEntry, checked_opened_regular_metadata, entry_text, private_registry_root,
    read_entry, reject_unsafe_existing_file, write_row,
};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

const LAUNCH_GATE_NAME: &str = ".launch.lock";
const GATE_POLL: Duration = Duration::from_millis(50);
const UNSAFE_LOCK: &str = "registry lock is unsafe";

/// The exclusive claim on one slot. It ends when every copy of it is closed.
///
/// It must not unlock when dropped, as a [`HeldFile`] does: that would also free
/// the claim of the daemon it was handed to.
#[derive(Debug)]
pub struct SlotLock {
    file: File,
    registry: PathBuf,
}

/// What a slot's registry row says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryRow {
    Missing,
    /// Something is there that is no readable row of this user's.
    Unreadable,
    Present(Box<RegistryEntry>),
}

impl SlotLock {
    /// Claim the slot of the row `registry`, waiting for its holder.
    ///
    /// # Errors
    ///
    /// The registry is not private, or the lock file is unsafe.
    pub fn acquire(registry: &Path) -> Result<Self, BgjobError> {
        let lock = Self::open(registry)?;
        lock.file.lock().map_err(|error| io_error(&error))?;
        lock.verified()
    }

    /// [`Self::acquire`] without the wait: `None` while another holds it.
    ///
    /// # Errors
    ///
    /// As [`Self::acquire`].
    pub fn try_acquire(registry: &Path) -> Result<Option<Self>, BgjobError> {
        let lock = Self::open(registry)?;
        match lock.file.try_lock() {
            Ok(()) => lock.verified().map(Some),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(io_error(&error)),
        }
    }

    /// Take over the claim a launcher handed down as the open file `file`.
    ///
    /// # Errors
    ///
    /// `file` is not the slot's lock file, or another holds the claim.
    pub fn inherited(file: File, registry: &Path) -> Result<Self, BgjobError> {
        let lock = Self {
            file,
            registry: registry.to_path_buf(),
        }
        .verified()?;
        // On the inherited open file this keeps the claim; on any other it
        // fails while the launcher has it.
        lock.file
            .try_lock()
            .map_err(|_| BgjobError::Invalid("registry slot is not claimed".to_owned()))?;
        Ok(lock)
    }

    /// Another copy of the same claim, to hand to a child.
    ///
    /// # Errors
    ///
    /// The descriptor cannot be copied.
    pub fn share(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// The row this claim is for.
    #[must_use]
    pub fn registry(&self) -> &Path {
        &self.registry
    }

    /// The slot's row, a missing one told from an unreadable one.
    #[must_use]
    pub fn row(&self) -> RegistryRow {
        read_row(&self.registry)
    }

    /// Whether the slot's row is still the one of the job `entry`.
    #[must_use]
    pub fn is_held_by(&self, entry: &RegistryEntry) -> bool {
        matches!(self.row(), RegistryRow::Present(current) if is_same_job(&current, entry))
    }

    /// Whether this claim is on the slot of today's registry still, and the slot
    /// the job `entry`'s.
    #[must_use]
    pub fn still_claims(&self, entry: &RegistryEntry) -> bool {
        self.check_file().is_ok() && self.is_held_by(entry)
    }

    /// Write `entry` over the slot's row. It never makes a registry that is
    /// gone again, and never writes into one made since: a job whose registry
    /// was removed has to end, not to go on under a new one.
    ///
    /// # Errors
    ///
    /// The registry is gone or another one, or the row can't be written safely.
    pub fn rewrite_row(&self, entry: &RegistryEntry) -> Result<(), BgjobError> {
        self.check_file()?;
        write_row(&self.registry, &entry_text(entry)?)
    }

    fn open(registry: &Path) -> Result<Self, BgjobError> {
        let root = registry
            .parent()
            .ok_or_else(|| BgjobError::Invalid("registry path has no parent".to_owned()))?;
        private_registry_root(root)?;
        Ok(Self {
            file: open_lock(&registry.with_extension("lock"))?,
            registry: registry.to_path_buf(),
        })
    }

    fn verified(self) -> Result<Self, BgjobError> {
        self.check_file()?;
        Ok(self)
    }

    /// Refuse a claim whose open file is not the one at the slot's lock path.
    fn check_file(&self) -> Result<(), BgjobError> {
        checked_opened_regular_metadata(
            &self.file,
            &self.registry.with_extension("lock"),
            UNSAFE_LOCK,
        )
        .map(|_| ())
    }
}

/// Whether two rows are the same job's: one daemon and one worker.
#[must_use]
pub fn is_same_job(one: &RegistryEntry, other: &RegistryEntry) -> bool {
    one.daemon == other.daemon && one.child == other.child
}

/// Read a row, a missing one told from an unreadable one.
#[must_use]
pub fn read_row(registry: &Path) -> RegistryRow {
    if let Some(entry) = read_entry(registry) {
        return RegistryRow::Present(Box::new(entry));
    }
    match fs::symlink_metadata(registry) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => RegistryRow::Missing,
        _ => RegistryRow::Unreadable,
    }
}

/// The right to launch, or alone to remove a session directory.
#[derive(Debug)]
pub struct LaunchGate {
    _held: HeldFile,
}

impl LaunchGate {
    /// Share the gate with other launches, waiting for a removal to end.
    ///
    /// # Errors
    ///
    /// The registry is not private, or the lock file is unsafe.
    pub fn launch(registry_root: &Path) -> Result<Self, BgjobError> {
        let file = Self::open(registry_root)?;
        let held = HeldFile::lock_shared(file).map_err(|error| io_error(&error))?;
        Ok(Self { _held: held })
    }

    /// Have the gate alone, or `None` when a launch still holds it after `wait`.
    ///
    /// # Errors
    ///
    /// As [`Self::launch`].
    pub fn removal(registry_root: &Path, wait: Duration) -> Result<Option<Self>, BgjobError> {
        let mut file = Self::open(registry_root)?;
        let deadline = Instant::now() + wait;
        loop {
            match HeldFile::try_lock(file) {
                Ok(held) => return Ok(Some(Self { _held: held })),
                Err((again, TryLockError::WouldBlock)) if Instant::now() < deadline => {
                    file = again;
                    std::thread::sleep(GATE_POLL);
                }
                Err((_, TryLockError::WouldBlock)) => return Ok(None),
                Err((_, TryLockError::Error(error))) => return Err(io_error(&error)),
            }
        }
    }

    fn open(registry_root: &Path) -> Result<File, BgjobError> {
        private_registry_root(registry_root)?;
        open_lock(&registry_root.join(LAUNCH_GATE_NAME))
    }
}

fn open_lock(path: &Path) -> Result<File, BgjobError> {
    reject_unsafe_existing_file(path, UNSAFE_LOCK)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
    let file = options.open(path).map_err(|error| io_error(&error))?;
    checked_opened_regular_metadata(&file, path, UNSAFE_LOCK)?;
    Ok(file)
}

fn io_error(error: &io::Error) -> BgjobError {
    BgjobError::Io(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{LaunchGate, SlotLock};
    use std::{fs, os::unix::fs::PermissionsExt as _, time::Duration};

    #[test]
    fn a_handed_down_claim_outlives_its_launcher() {
        let root = tempfile::tempdir().expect("root");
        let registry = root.path().join("run-step.env");
        let launcher = SlotLock::acquire(&registry).expect("claim");
        assert!(SlotLock::try_acquire(&registry).expect("look").is_none());
        let daemon =
            SlotLock::inherited(launcher.share().expect("copy"), &registry).expect("inherited");
        drop(launcher);
        assert!(SlotLock::try_acquire(&registry).expect("look").is_none());
        drop(daemon);
        assert!(SlotLock::try_acquire(&registry).expect("look").is_some());
        let other = fs::File::create(root.path().join("other")).expect("file");
        assert!(SlotLock::inherited(other, &registry).is_err());
    }

    #[test]
    fn a_removal_and_a_launch_exclude_each_other() {
        let root = tempfile::tempdir().expect("root");
        let first = LaunchGate::launch(root.path()).expect("launch");
        let second = LaunchGate::launch(root.path()).expect("launches share");
        let removal = || LaunchGate::removal(root.path(), Duration::ZERO).expect("look");
        assert!(removal().is_none());
        drop((first, second));
        assert!(removal().is_some());
    }

    #[test]
    fn a_registry_others_can_write_takes_no_claim() {
        let root = tempfile::tempdir().expect("root");
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o777)).expect("mode");
        assert!(SlotLock::acquire(&root.path().join("run-step.env")).is_err());
        assert!(LaunchGate::launch(root.path()).is_err());
    }
}
