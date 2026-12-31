//! Whether the machine has room for one more long build or test (#10524).
//!
//! It is measured in one place for `checks run --long` and for `make push-check`. This
//! module needs the standard library alone: `larch-validate`, which `rustc` builds without
//! Cargo, includes it by its path.

use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Processors that one run is taken to need while its load doesn't show yet.
pub const PROCESSORS: u64 = 4;
/// The load average up to which there is room, for each processor.
///
/// macOS shares them fairly:
/// Clippy took 28 s and the build 26 s at a load of 30 on 18 processors, with none idle, and
/// 23 s and 21 s at a load of 17 (#10056).
pub const LOAD: u64 = 2;
/// So long a run doesn't show yet in the load average.
const NEW: Duration = Duration::from_secs(30);

/// What a shell asks the system: the pressure on the memory (1 is none), the processors and
/// the load average, each on a line of its own.
pub const ASK: &str = if cfg!(target_os = "macos") {
    MACOS
} else {
    LINUX
};
const MACOS: &str =
    "LC_ALL=C sysctl -n kern.memorystatus_vm_pressure_level hw.logicalcpu vm.loadavg";
/// Linux tells what is available without swapping. Less than a tenth is short.
const LINUX: &str = "awk '/^MemTotal:/ { all = $2 } /^MemAvailable:/ { free = $2 }
        END { if (all == \"\" || free == \"\") exit 1; print (free * 10 < all ? 2 : 1) }' /proc/meminfo
    getconf _NPROCESSORS_ONLN
    cat /proc/loadavg";

/// How busy the machine is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Machine {
    pub is_short_of_memory: bool,
    pub processors: u64,
    pub load: u64,
}

impl Machine {
    /// What the answer to [`ASK`] says, or `None` when it can't be read.
    #[must_use]
    pub fn of(said: &str) -> Option<Self> {
        let mut lines = said.lines();
        let pressure: u32 = lines.next()?.trim().parse().ok()?;
        let processors = lines
            .next()?
            .trim()
            .parse()
            .ok()
            .filter(|count| *count > 0)?;
        // `{ 2.13 3.10 4.00 }` on macOS, `2.13 3.10 4.00 1/99 1234` on Linux.
        let load = lines.next()?.trim_start_matches(['{', ' ']);
        let (whole, _) = load.split_once('.')?;
        Some(Self {
            is_short_of_memory: pressure != 1,
            processors,
            load: whole.parse().ok()?,
        })
    }

    /// The load with `new` runs that don't show yet, when that is no more than
    /// `for_each` processor.
    ///
    /// # Errors
    /// Why there is no room.
    pub fn room(&self, for_each: u64, new: u64) -> Result<u64, String> {
        let load = self.load + new * PROCESSORS;
        if self.is_short_of_memory {
            Err("the machine is short of memory".to_owned())
        } else if load > for_each * self.processors {
            Err(format!(
                "the machine is busy, its load is {load} on {} processors",
                self.processors
            ))
        } else {
            Ok(load)
        }
    }
}

/// A free one of the places `1` to `count` in `directory`, if there is one, and how many of
/// the others are new, so that their load doesn't show yet.
///
/// The place is held until the file
/// is closed, also by the end of the process. Hold a lock of your own around this and
/// [`begin`], so that no two take the same room.
///
/// # Errors
/// A place that can't be opened.
pub fn place(directory: &Path, count: u64) -> Result<(Option<File>, u64), String> {
    let (mut mine, mut new) = (None, 0);
    for number in 1..=count {
        let path = directory.join(number.to_string());
        if let Some(place) = try_lock(&path)? {
            mine = mine.or(Some(place));
        } else {
            let began = fs::metadata(&path).and_then(|file| file.modified());
            let shows = began.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= NEW));
            new += u64::from(!shows);
        }
    }
    Ok((mine, new))
}

/// Say that the run in `place` begins now.
///
/// # Errors
/// The time can't be written.
pub fn begin(place: &File) -> Result<(), String> {
    place
        .set_modified(SystemTime::now())
        .map_err(|error| error.to_string())
}

fn open_lock(path: &Path) -> Result<File, String> {
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The lock on `path`, or none while another holds it.
///
/// # Errors
/// It can't be opened or locked.
pub fn try_lock(path: &Path) -> Result<Option<File>, String> {
    let file = open_lock(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(format!("{}: {error}", path.display())),
    }
}

/// The lock on `path`, once nobody else holds it.
///
/// # Errors
/// As [`try_lock`].
pub fn lock(path: &Path) -> Result<File, String> {
    let file = open_lock(path)?;
    file.lock()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "1\n18\n{ 35.90 36.84 33.47 }\n";

    fn load_of(load: u64) -> Machine {
        Machine {
            is_short_of_memory: false,
            processors: 18,
            load,
        }
    }

    #[test]
    fn both_systems_are_read() {
        assert_eq!(Machine::of(MAC), Some(load_of(35)));
        let linux = "2\n4\n0.52 0.58 0.59 1/389 12345\n";
        let short = Machine {
            is_short_of_memory: true,
            processors: 4,
            load: 0,
        };
        assert_eq!(Machine::of(linux), Some(short));
        for unread in [
            "",
            "1\n18\n",
            "1\n0\n1.0\n",
            "1\n18\nno load\n",
            "?\n18\n1.0\n",
        ] {
            assert_eq!(Machine::of(unread), None, "{unread:?}");
        }
    }

    #[test]
    fn room_ends_with_the_load_the_new_runs_and_the_memory() {
        assert_eq!(load_of(35).room(LOAD, 0), Ok(35));
        assert!(load_of(35).room(LOAD, 1).is_err(), "one more just began");
        assert!(load_of(37).room(LOAD, 0).is_err());
        let short = Machine {
            is_short_of_memory: true,
            ..load_of(1)
        };
        assert!(short.room(LOAD, 0).is_err_and(|why| why.contains("memory")));
    }
}
