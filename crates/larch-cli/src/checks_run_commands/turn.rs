//! The turn of a long check (#10524): it starts when the machine has room, one after
//! another in the order in which they came.
//!
//! The places and the line are files below the home directory, so every epic, session
//! and account of one user shares them. Each is held by a lock, which the system frees
//! when its process ends, however it ends.

use crate::child_process::{bounded_request, run_bounded};
use larch_core::{
    ExternalProgram, HostUtilityProgram,
    machine_room::{ASK, LOAD, Machine, begin, lock, place, try_lock},
};
use std::{
    fs::{self, File},
    os::unix::fs::DirBuilderExt as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How many long checks run at once, unless [`SETTING`] says another number.
const PLACES: u64 = 2;
const SETTING: &str = "LARCH_LONG_CHECKS";
const PAUSE: Duration = Duration::from_secs(10);
const LOOK_LIMIT: Duration = Duration::from_secs(15);

/// What a long check asks for its place.
pub(super) struct Room {
    pub directory: PathBuf,
    pub places: u64,
    /// How busy the machine is, or why that can't be read.
    pub look: fn() -> Result<Machine, String>,
    /// Between two looks of one that waits.
    pub pause: Duration,
}

/// What became of the wait for a place.
#[derive(Debug)]
pub(super) enum Turn {
    /// The check may run while this is open.
    Now(File),
    /// There is no room, and its repository leaves it to CI.
    Left(String),
    /// Its time to wait is over, and why it had no place until then.
    Over(String),
}

/// Why there is no place now.
#[derive(Debug)]
struct NoRoom {
    why: String,
    /// Whether that was seen. Others may only wait before it, or something couldn't be
    /// read, so nobody knows whether there is room.
    is_seen: bool,
}

impl NoRoom {
    const fn seen(why: String) -> Self {
        Self { why, is_seen: true }
    }

    const fn unread(why: String) -> Self {
        Self {
            why,
            is_seen: false,
        }
    }
}

impl Room {
    /// That of this machine and user.
    ///
    /// # Errors
    /// A setting that is no number of places, or no home directory.
    pub fn of_this_user() -> Result<Self, String> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = (home.filter(|home| home.is_absolute()))
            .ok_or("HOME names no directory, where long checks wait for their turn")?;
        let places = match std::env::var(SETTING) {
            Ok(text) if !text.is_empty() => (text.parse().ok())
                .filter(|places| (1..=64).contains(places))
                .ok_or_else(|| format!("{SETTING} is no whole number from 1 to 64"))?,
            _ => PLACES,
        };
        Ok(Self {
            directory: home.join(".cache/larch/long-checks"),
            places,
            look,
            pause: PAUSE,
        })
    }

    /// Wait at most `within` for a place. With `leaves` it doesn't wait once it is known
    /// that there is no room. `tell` gets the reason of a wait when it begins.
    pub fn turn(&self, within: Duration, leaves: bool, tell: impl Fn(&str)) -> Turn {
        let began = Instant::now();
        let (mut mine, mut is_told) = (None, false);
        loop {
            let no = match self.ask(&mut mine, !within.is_zero()) {
                Ok(place) => return Turn::Now(place),
                Err(no) => no,
            };
            if leaves && no.is_seen {
                return Turn::Left(no.why);
            }
            let left = within.saturating_sub(began.elapsed());
            if left.is_zero() {
                return Turn::Over(no.why);
            }
            if !is_told {
                tell(&no.why);
                is_told = true;
            }
            std::thread::sleep(self.pause.min(left));
        }
    }

    /// A place, if there is room and nobody came before. Else, when `waits`, one stands in
    /// the line from now on, at `mine`.
    fn ask(&self, mine: &mut Option<(u64, File)>, waits: bool) -> Result<File, NoRoom> {
        let line = self.directory.join("line");
        let made = fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&line);
        made.map_err(|error| NoRoom::unread(format!("{}: {error}", line.display())))?;
        // One at a time, so that no two take the same room or number.
        let _asks = lock(&self.directory.join("look")).map_err(NoRoom::unread)?;
        let (before, last) =
            in_line(&line, mine.as_ref().map(|mine| mine.0)).map_err(NoRoom::unread)?;
        let found = self.place().and_then(|place| {
            if before == 0 {
                begin(&place).map_err(NoRoom::unread)?;
                Ok(place)
            } else {
                let why = format!("{before} long checks wait before it");
                Err(NoRoom {
                    why,
                    is_seen: false,
                })
            }
        });
        if found.is_err() && waits && mine.is_none() {
            let number = last + 1;
            let held = try_lock(&line.join(number.to_string())).map_err(NoRoom::unread)?;
            *mine = held.map(|held| (number, held));
        }
        found
    }

    /// A place with room for its check, whoever waits for it.
    fn place(&self) -> Result<File, NoRoom> {
        let (place, new) = place(&self.directory, self.places).map_err(NoRoom::unread)?;
        let place = place
            .ok_or_else(|| NoRoom::seen(format!("{} long checks run already", self.places)))?;
        let machine = (self.look)().map_err(|why| {
            NoRoom::unread(format!("how busy the machine is can't be read: {why}"))
        })?;
        machine.room(LOAD, new).map_err(NoRoom::seen)?;
        Ok(place)
    }
}

/// How many wait in `line` before `mine`, or at all, and the last number. The file of one
/// that waits no more is removed.
fn in_line(line: &Path, mine: Option<u64>) -> Result<(usize, u64), String> {
    let failed = |error| format!("{}: {error}", line.display());
    let (mut before, mut last) = (0, 0);
    for entry in fs::read_dir(line).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        let Some(number) = name.to_str().and_then(|name| name.parse::<u64>().ok()) else {
            continue;
        };
        last = last.max(number);
        if mine.is_none_or(|mine| number < mine) {
            let path = line.join(number.to_string());
            if try_lock(&path)?.is_some() {
                fs::remove_file(&path).map_err(failed)?;
            } else {
                before += 1;
            }
        }
    }
    Ok((before, last))
}

fn look() -> Result<Machine, String> {
    let program = ExternalProgram::HostUtility(HostUtilityProgram::MachineLoad);
    let words = ["-ec", ASK].map(Into::into);
    let asked = bounded_request(program, words, LOOK_LIMIT, Duration::from_secs(1), 4096)?;
    let said = run_bounded(asked)?;
    Machine::of(&String::from_utf8_lossy(said.stdout()))
        .ok_or_else(|| "the system gives no such numbers".to_owned())
}

#[cfg(test)]
mod turn_tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::channel,
    };

    const CALM: Machine = Machine {
        is_short_of_memory: false,
        processors: 18,
        load: 27,
    };
    const LONG: Duration = Duration::from_secs(60);

    fn room(home: &Path, places: u64, look: fn() -> Result<Machine, String>) -> Room {
        Room {
            directory: home.join("long-checks"),
            places,
            look,
            pause: Duration::from_millis(5),
        }
    }

    fn over(turn: Turn) -> String {
        match turn {
            Turn::Over(why) => why,
            other => panic!("{other:?}"),
        }
    }

    /// Two epics with room for one: the later ones wait in the order they came, and one
    /// that is gone holds up nobody.
    #[test]
    fn long_checks_run_one_after_another_in_their_order() {
        let home = tempfile::tempdir().expect("home");
        let ask = || room(home.path(), 1, || Ok(CALM));
        let Turn::Now(first) = ask().turn(LONG, false, |_| ()) else {
            panic!("there is room");
        };
        let why = over(ask().turn(Duration::ZERO, false, |_| ()));
        assert!(why.contains("1 long checks run already"), "{why}");
        // It gave up, or its process died: the system freed its lock.
        over(ask().turn(Duration::from_millis(1), false, |_| ()));
        let (waits, waiting) = channel();
        let (runs, running) = channel();
        std::thread::scope(|scope| {
            for name in ["second", "third"] {
                let (waits, runs, room) = (waits.clone(), runs.clone(), ask());
                scope.spawn(move || {
                    let turn =
                        room.turn(LONG, false, |why| waits.send(why.to_owned()).expect("told"));
                    assert!(matches!(turn, Turn::Now(_)), "{turn:?}");
                    runs.send(name).expect("ran");
                });
                waiting.recv_timeout(LONG).expect("it waits");
            }
            assert!(running.try_recv().is_err(), "nobody runs beside the first");
            drop(first);
            assert_eq!(running.recv_timeout(LONG), Ok("second"));
            assert_eq!(running.recv_timeout(LONG), Ok("third"));
        });
    }

    /// Several starts within one second: each takes room before its load shows.
    #[test]
    fn a_run_that_just_began_counts_before_its_load_shows() {
        let home = tempfile::tempdir().expect("home");
        let ask = || room(home.path(), 9, || Ok(CALM)).turn(Duration::ZERO, false, |_| ());
        let held: Vec<Turn> = (0..3).map(|_| ask()).collect();
        assert!(
            held.iter().all(|turn| matches!(turn, Turn::Now(_))),
            "{held:?}"
        );
        let why = over(ask());
        assert!(why.contains("its load is 39 on 18 processors"), "{why}");
    }

    #[test]
    fn only_a_machine_known_to_be_busy_leaves_a_check_to_ci() {
        let ask = |look: fn() -> Result<Machine, String>, leaves| {
            // A place of its own, for a program that another test starts at this moment
            // holds every open lock until it runs.
            let home = tempfile::tempdir().expect("home");
            room(home.path(), 1, look).turn(Duration::from_millis(12), leaves, |_| ())
        };
        let short = || {
            Ok(Machine {
                is_short_of_memory: true,
                ..CALM
            })
        };
        let left = ask(short, true);
        assert!(
            matches!(&left, Turn::Left(why) if why.contains("memory")),
            "{left:?}"
        );
        assert!(over(ask(short, false)).contains("memory"));
        let unread = || Err("no answer".to_owned());
        for leaves in [true, false] {
            assert!(over(ask(unread, leaves)).contains("can't be read"));
        }
        assert!(matches!(ask(|| Ok(CALM), true), Turn::Now(_)));
        // One that comes behind another isn't left for that: with room it only waits.
        let home = tempfile::tempdir().expect("home");
        let line = home.path().join("long-checks/line");
        fs::create_dir_all(&line).expect("line");
        let _first = lock(&line.join("7")).expect("one waits");
        for (look, why) in [
            ((|| Ok(CALM)) as fn() -> _, "1 long checks wait before it"),
            (unread, "can't be read"),
        ] {
            let turn = room(home.path(), 1, look).turn(Duration::from_millis(12), true, |_| ());
            assert!(over(turn).contains(why), "{why}");
        }
    }

    /// A look that takes longer than the pause hides no wait.
    #[test]
    fn a_wait_is_told_once() {
        static LOOKS: AtomicUsize = AtomicUsize::new(0);
        let home = tempfile::tempdir().expect("home");
        let slow = || {
            std::thread::sleep(Duration::from_millis(6));
            if LOOKS.fetch_add(1, Ordering::Relaxed) < 3 {
                Err("no answer".to_owned())
            } else {
                Ok(CALM)
            }
        };
        let told = std::cell::RefCell::new(Vec::new());
        let tell = |why: &str| told.borrow_mut().push(why.to_owned());
        let turn = room(home.path(), 1, slow).turn(LONG, true, tell);
        assert!(matches!(turn, Turn::Now(_)), "{turn:?}");
        assert_eq!(told.borrow().len(), 1, "{told:?}");
    }

    /// The system that this runs on tells how busy it is.
    #[test]
    fn this_system_is_read() {
        let _starts = larch_unit_test_starts::starting_programs();
        let machine = look().expect("read");
        assert!(machine.processors > 0);
    }
}
