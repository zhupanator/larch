//! The one guard of a system lock on an open file (#9997).

use std::{
    fs::{File, TryLockError},
    io,
    ops::Deref,
};

/// An open file with a system lock on it. Dropping it unlocks: closing the file
/// alone would leave the lock with a child process forked while it was open.
///
/// Any other copy of the open file loses the lock too, so a lock that is handed
/// to a child on purpose is no `HeldFile`.
///
/// It gives out its file only shared, so that no caller can swap the locked file
/// for another. Read, write and seek through `&File`.
#[derive(Debug)]
pub struct HeldFile(File);

impl HeldFile {
    /// Lock `file` alone, waiting for its holders.
    ///
    /// # Errors
    /// The system can't lock the file.
    pub fn lock(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }

    /// Share the lock of `file`, waiting for one who has it alone.
    ///
    /// # Errors
    /// The system can't lock the file.
    pub fn lock_shared(file: File) -> io::Result<Self> {
        file.lock_shared()?;
        Ok(Self(file))
    }

    /// [`Self::lock`] without the wait.
    ///
    /// # Errors
    /// Another holds the lock, or the system can't lock the file, which comes
    /// back for another try.
    pub fn try_lock(file: File) -> Result<Self, (File, TryLockError)> {
        match file.try_lock() {
            Ok(()) => Ok(Self(file)),
            Err(error) => Err((file, error)),
        }
    }
}

impl Drop for HeldFile {
    fn drop(&mut self) {
        // Closing the file is all that is left to do if this fails.
        let _ = self.0.unlock();
    }
}

impl Deref for HeldFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::HeldFile;
    use std::fs::{File, TryLockError};

    /// The second descriptor stands for a child's between `fork` and `exec`.
    #[test]
    fn a_dropped_guard_frees_a_lock_that_another_descriptor_shares() {
        let file = tempfile::NamedTempFile::new().expect("file");
        let open = || File::open(file.path()).expect("open");
        let guards: [fn(File) -> HeldFile; 3] = [
            |file| HeldFile::lock(file).expect("lock"),
            |file| HeldFile::lock_shared(file).expect("shared lock"),
            |file| HeldFile::try_lock(file).expect("free lock"),
        ];
        for guard in guards {
            let held = guard(open());
            let shared = held.try_clone().expect("second descriptor");
            assert!(matches!(
                HeldFile::try_lock(open()),
                Err((_, TryLockError::WouldBlock))
            ));
            drop(held);
            HeldFile::try_lock(open()).expect("free at once");
            drop(shared);
        }
    }
}
