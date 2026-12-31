//! The requests of all clones on this machine. One runs at a time: the most urgent
//! class first, and within a class in the order they were asked. Quick runs share a
//! turn.
//!
//! `~/.cache/larch-validate/requests/<number>-<identity>/` is one request. The identity
//! of a quick run begins with `QUICK`.
//!
//! - `alive`: locked by the request's worker for its whole life. The system
//!   frees the lock when the worker ends in any way, so no pid is ever trusted.
//! - `status`: the result, written whole and once. Its first word is `PASS`,
//!   `FAIL` or `MACHINE`.
//! - `clone`: the clone in whose folder the validation runs, see `trees.rs`.
//! - `askers/`: the clone, branch and settings of each asker.
//! - `wanted`: the identity it has now, if its asker went on to a later commit.
//! - `class`: its `Class` as a number, and when it was asked. A request without it is
//!   of an older larch-validate, which starts once every one asked before has ended.
//! - `began`: its turn has come, so its commit stays.
//! - `alternates`: its larch-validate puts it before a heavy run that
//!   would follow on another.
//! - `progress`, `logs/`, `children`, `deadlines/`, `keep/`: see their writers.
//!
//! `last-turn` beside `requests/` says whether the last turn was that of a heavy run.
//! Clean-ups and quick runs leave it as it is.

use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::children;
use crate::host::Host;

const KEPT: usize = 20;

/// A validation that has waited this long is passed by no later quick run.
pub const VALIDATION_WAITS_S: u64 = 600;

/// A heavy run that has waited this long is passed by no later validation or quick
/// run.
pub const HEAVY_WAITS_S: u64 = 1800;

/// So many quick runs share a turn. Four at once took 190 s on 2026-12-29, and one
/// after the other 312 s.
const QUICK_TOGETHER: usize = 4;

/// Begins the identity of a quick run, whatever its class.
pub const QUICK: &str = "quick-";

/// What a request is for, the most urgent first. `docs/validate.md` says who may
/// ask for which.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Repair,
    CleanUp,
    Urgent,
    Quick,
    Validation,
    Heavy,
}

impl Class {
    const EACH: [Self; 6] = [
        Self::Repair,
        Self::CleanUp,
        Self::Urgent,
        Self::Quick,
        Self::Validation,
        Self::Heavy,
    ];

    /// The number in the file `class`. A larch-validate from before the quick runs had
    /// turns knows 1 to 5. For it a quick run is a validation: with a number that it
    /// doesn't know, it and a quick run could each wait for the other.
    const fn number(self) -> u8 {
        match self {
            Self::Repair => 1,
            Self::CleanUp => 2,
            Self::Urgent => 3,
            Self::Quick | Self::Validation => 4,
            Self::Heavy => 5,
        }
    }

    const fn words(self) -> &'static str {
        match self {
            Self::Repair => "a repair of main",
            Self::CleanUp => "a clean-up",
            Self::Urgent => "an urgent validation",
            Self::Quick => "a quick run",
            Self::Validation => "a validation",
            Self::Heavy => "a heavy run or measurement",
        }
    }
}

/// What a request finds when it asks for its turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Turn {
    /// It has begun, as the request with this identity.
    Begun(String),
    /// It waits. The words name its class and those before it.
    Waits(String),
    /// These died and left programs, which have to be stopped first.
    Left(Vec<Request>),
    /// Another gave it a result.
    Ended,
}

pub struct Queue {
    pub root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub directory: PathBuf,
    pub identity: String,
}

/// Write a file so that no reader sees a part of it.
pub fn write_whole(path: &Path, text: &str) -> Result<(), String> {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(name);
    fs::write(&new, text)
        .and_then(|()| fs::rename(&new, path))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The larch-validate of the commit that a request is for, in its directory. The one
/// in the clone can be built anew before the turn comes.
pub fn program_of(identity: &str) -> String {
    format!("larch-validate-{identity}")
}

/// Give `request` this process's program as the one of `identity`. The worker can be
/// running the one that is there, so it gets another file.
pub fn hand_program(request: &Request, identity: &str) -> Result<PathBuf, String> {
    let program = request.path(&program_of(identity));
    let new = request.path("program.new");
    std::env::current_exe()
        .and_then(|myself| fs::copy(myself, &new))
        .and_then(|_| fs::rename(&new, &program))
        .map_err(|error| format!("{}: {error}", program.display()))?;
    Ok(program)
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
pub fn try_lock(path: &Path) -> Result<Option<File>, String> {
    let file = open_lock(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(format!("{}: {error}", path.display())),
    }
}

/// The lock on `path`, once nobody else holds it.
pub fn lock(path: &Path) -> Result<File, String> {
    let file = open_lock(path)?;
    file.lock()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(file)
}

impl Request {
    pub fn at(directory: PathBuf) -> Option<Self> {
        let name = directory.file_name()?.to_str()?;
        let (number, identity) = name.split_once('-')?;
        number.parse::<u64>().ok()?;
        let wanted = fs::read_to_string(directory.join("wanted"));
        let identity = match wanted {
            Ok(wanted) => wanted,
            Err(error) if error.kind() == ErrorKind::NotFound && directory.is_dir() => {
                identity.to_owned()
            }
            // Then it is nobody's.
            Err(_) => String::new(),
        };
        Some(Self {
            directory,
            identity,
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    pub fn status(&self) -> Option<String> {
        fs::read_to_string(self.path("status")).ok()
    }

    pub fn is_alive(&self) -> Result<bool, String> {
        Ok(try_lock(&self.path("alive"))?.is_none())
    }

    /// Whether `asker` alone asked. In a request of an older larch nobody has.
    fn is_only_of(&self, asker: &str) -> bool {
        let askers: Vec<PathBuf> = fs::read_dir(self.path("askers"))
            .into_iter()
            .flatten()
            .map(|entry| entry.map_or_else(|_| PathBuf::new(), |entry| entry.path()))
            .collect();
        !askers.is_empty()
            && askers
                .iter()
                .all(|one| fs::read_to_string(one).is_ok_and(|text| text == asker))
    }

    fn is_quick(&self) -> bool {
        self.identity.starts_with(QUICK)
    }

    /// Its class, and when it was asked.
    fn class(&self) -> Option<(Class, u64)> {
        let text = fs::read_to_string(self.path("class")).ok()?;
        let (number, asked) = text.split_once(' ')?;
        let number: u8 = number.parse().ok()?;
        let class = match Class::EACH.into_iter().find(|one| one.number() == number)? {
            Class::Quick if !self.is_quick() => Class::Validation,
            class => class,
        };
        Some((class, asked.parse().ok()?))
    }

    fn write_class(&self, class: Class, asked: u64) -> Result<(), String> {
        write_whole(&self.path("class"), &format!("{} {asked}", class.number()))
    }

    /// Give it `class` if that is more urgent than its own and it still waits. The
    /// caller holds the queue's `lock`.
    pub fn raise(&self, class: Class) -> Result<(), String> {
        match self.class() {
            Some((now, asked)) if class < now && !self.path("began").exists() => {
                self.write_class(class, asked)
            }
            _ => Ok(()),
        }
    }

    /// Give the request its result, unless it has one.
    pub fn end(&self, text: &str) -> Result<(), String> {
        if self.status().is_some() {
            return Ok(());
        }
        write_whole(&self.path("status"), text)
    }
}

impl Queue {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(root.join("requests"))
            .map_err(|error| format!("{}: {error}", root.display()))?;
        Ok(Self { root })
    }

    /// Held for moments, by whoever adds a request or ends those of others.
    pub fn lock(&self) -> Result<File, String> {
        lock(&self.root.join("lock"))
    }

    /// Every request, the first asked first.
    pub fn requests(&self) -> Result<Vec<Request>, String> {
        let directory = self.root.join("requests");
        let entries = fs::read_dir(&directory)
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        let mut requests: Vec<Request> = entries
            .filter_map(|entry| Request::at(entry.ok()?.path()))
            .collect();
        requests.sort_by(|a, b| a.directory.cmp(&b.directory));
        Ok(requests)
    }

    /// The live request with this identity, whose result a caller may share.
    pub fn live(&self, identity: &str) -> Result<Option<Request>, String> {
        for request in self.requests()? {
            if request.identity == identity && request.status().is_none() && request.is_alive()? {
                return Ok(Some(request));
            }
        }
        Ok(None)
    }

    /// Whether a validation of `clone` waits or runs. The caller holds `lock`.
    pub fn has_live_of(&self, clone: &Path) -> Result<bool, String> {
        for request in self.requests()? {
            if request.status().is_some() || !request.is_alive()? {
                continue;
            }
            match fs::read_to_string(request.path("clone")) {
                Ok(of) if Path::new(&of) == clone => return Ok(true),
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(format!("{}: {error}", request.directory.display()));
                }
                // Without it, it is of an older larch-validate, or no validation.
                _ => {}
            }
        }
        Ok(false)
    }

    /// Add a request that is asked `now`. The caller holds `lock`, and gives the
    /// returned `alive` lock to the worker it starts.
    pub fn add(&self, identity: &str, class: Class, now: u64) -> Result<(Request, File), String> {
        let requests = self.requests()?;
        let mut ended = Vec::new();
        for old in &requests {
            if old.is_alive()? || old.path("children").exists() {
                continue;
            }
            // A quick run has told its result, and its logs are in its clone.
            if old.is_quick() {
                let _ = fs::remove_dir_all(&old.directory);
            } else {
                // The result is the last file that a request gets in its directory.
                let at = fs::metadata(&old.directory).and_then(|found| found.modified());
                ended.push((at.ok(), &old.directory));
            }
        }
        ended.sort();
        for (_, old) in ended.iter().rev().skip(KEPT) {
            // What stays is tried again at the next request.
            let _ = fs::remove_dir_all(old);
        }
        let last = requests
            .last()
            .and_then(|request| request.directory.file_name()?.to_str()?.split('-').next())
            .and_then(|number| number.parse::<u64>().ok())
            .unwrap_or(0);
        let name = format!("{:012}-{identity}", last + 1);
        let directory = self.root.join("requests").join(name);
        // The driver of an older branch still writes into `prs`.
        for part in ["logs", "askers", "deadlines", "keep", "prs"] {
            fs::create_dir_all(directory.join(part)).map_err(|error| error.to_string())?;
        }
        let request = Request::at(directory).ok_or("a request without a number")?;
        let alive =
            try_lock(&request.path("alive"))?.ok_or("another worker has the new request")?;
        write_whole(&request.path("alternates"), "")?;
        request.write_class(class, now)?;
        Ok((request, alive))
    }

    /// The requests whose worker died and left programs.
    pub fn dead(&self) -> Result<Vec<Request>, String> {
        let mut dead = Vec::new();
        for request in self.requests()? {
            if request.path("children").exists() && !request.is_alive()? {
                dead.push(request);
            }
        }
        Ok(dead)
    }

    /// The request of `asker` alone that waits, made one for `identity`: a clone
    /// went on to a later commit of its branch. It keeps its place and its worker,
    /// and has the more urgent class of the two. `give` hands it what the later commit
    /// needs; when that fails it stays the earlier one's. The caller holds `lock`.
    pub fn renewed(
        &self,
        asker: &str,
        identity: &str,
        class: Class,
        give: &dyn Fn(&Request) -> Result<(), String>,
    ) -> Result<Option<Request>, String> {
        for old in self.requests()? {
            if old.status().is_none()
                && !old.path("began").exists()
                && old.is_only_of(asker)
                && old.is_alive()?
            {
                hand_program(&old, identity)?;
                give(&old)?;
                // First, so that no repair is ever left with too low a class.
                old.raise(class)?;
                write_whole(&old.path("wanted"), identity)?;
                return Ok(Request::at(old.directory));
            }
        }
        Ok(None)
    }

    /// Whether this process was started by a run that has the turn. It must not wait for
    /// one of its own: the two would wait for each other. The record of a run's programs
    /// comes a moment after their start, so this is asked at each look. A heavy run of a
    /// larch-validate from before the classes doesn't note that it has begun.
    pub fn is_within_a_turn(&self, host: &dyn Host) -> Result<bool, String> {
        let processes = host.processes()?;
        for one in self.requests()? {
            if (one.path("began").exists() || !one.path("class").exists())
                && one.status().is_none()
                && children::is_below(&one.directory, std::process::id(), &processes)
                && one.is_alive()?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// How many quick runs have the turn now, unless another has the queue's lock: it can
    /// keep it for long, and who asks this has a run to look after. `is_alive` takes a dead
    /// one's lock for a moment, so nobody else may look meanwhile.
    pub fn quick_runs(&self) -> Result<Option<u32>, String> {
        let Some(_lock) = try_lock(&self.root.join("lock"))? else {
            return Ok(None);
        };
        let mut runs = 0;
        for one in self.requests()? {
            if one.is_quick()
                && one.path("began").exists()
                && one.status().is_none()
                && one.is_alive()?
            {
                runs += 1;
            }
        }
        Ok(Some(runs))
    }

    /// Let `request` begin if nothing else is under way and it is the first of those
    /// that wait. This is one look under the lock, so never do two begin.
    pub fn turn(&self, request: &Request, now: u64) -> Result<Turn, String> {
        let _lock = self.lock()?;
        let me = Request::at(request.directory.clone()).ok_or("no request directory")?;
        if me.status().is_some() {
            return Ok(Turn::Ended);
        }
        // It went on as the program of a later commit, in the turn that it has.
        if me.path("began").exists() {
            return Ok(Turn::Begun(me.identity));
        }
        let (mut line, mut left) = (Vec::new(), Vec::new());
        // Nothing passes a request without a class in either direction: it looks at
        // the numbers alone.
        let mut older = 0;
        for one in self.requests()? {
            // Its programs are looked for last: what it noted just before its death or
            // its result counts.
            if !one.is_alive()? {
                if one.path("children").exists() {
                    left.push(one);
                }
                continue;
            }
            // With a result and programs it could not stop them.
            if one.status().is_some() && !one.path("children").exists() {
                continue;
            }
            let class = one.class();
            let rank = class.map(|(class, asked)| {
                let waited = now.saturating_sub(asked);
                match class {
                    Class::Validation if waited >= VALIDATION_WAITS_S => Class::Quick,
                    Class::Heavy if waited >= HEAVY_WAITS_S => Class::Quick,
                    _ => class,
                }
            });
            let waits = !one.path("began").exists();
            let words = class.map_or("one of an older larch-validate", |(class, _)| class.words());
            // `false` comes before `true`, and requests come in the order asked.
            line.push(((waits, older, rank.is_none(), rank), one, words));
            older += u32::from(rank.is_none());
        }
        if !left.is_empty() {
            return Ok(Turn::Left(left));
        }
        line.sort_by_key(|(place, ..)| *place);
        // While a validation waits, no heavy run follows on another. Only the first of
        // them has to know this: whoever stood before that heavy run stays there. With
        // an older one, or a request without a class between, it and the heavy run would
        // wait for each other.
        let first = |class| {
            line.iter().position(|((waits, ..), one, _)| {
                *waits && one.class().is_some_and(|(of, _)| of == class)
            })
        };
        if fs::read_to_string(self.root.join("last-turn")).is_ok_and(|last| last == "heavy")
            && let (Some(heavy), Some(validation)) = (first(Class::Heavy), first(Class::Validation))
            && heavy < validation
            && line[heavy].0.1 == line[validation].0.1
            && line[validation].1.path("alternates").exists()
        {
            line[heavy..=validation].rotate_right(1);
        }
        let mine = line.iter().position(|(_, one, _)| *one == me);
        let before = &line[..mine.ok_or("the worker does not hold its lock")?];
        let shares = me.is_quick()
            && before.len() < QUICK_TOGETHER
            && before
                .iter()
                .all(|((waits, ..), one, _)| !waits && one.is_quick());
        if before.is_empty() || shares {
            // A clean-up is short, and up to four quick runs begin in any order.
            match me.class() {
                Some((Class::CleanUp, _)) => {}
                _ if me.is_quick() => {}
                Some((Class::Heavy, _)) => write_whole(&self.root.join("last-turn"), "heavy")?,
                _ => write_whole(&self.root.join("last-turn"), "validation")?,
            }
            write_whole(&me.path("began"), "")?;
            return Ok(Turn::Begun(me.identity));
        }
        let mine = me.class().map_or("a request", |(class, _)| class.words());
        let before: Vec<&str> = before.iter().map(|(.., words)| *words).collect();
        Ok(Turn::Waits(format!(
            "waiting for its turn as {mine}, {} before it: {}",
            before.len(),
            before.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home, process};

    fn queue() -> (Home, Queue) {
        let home = Home::new(tempfile::tempdir().expect("home"));
        let queue = Queue::open(home.path().join("state")).expect("queue");
        (home, queue)
    }

    fn add(queue: &Queue, class: Class, now: u64) -> (Request, File) {
        queue.add("x", class, now).expect("a request")
    }

    fn begins(queue: &Queue, request: &Request, now: u64) -> bool {
        queue.turn(request, now) == Ok(Turn::Begun("x".to_owned()))
    }

    fn began(queue: &Queue, run: &Request, now: u64) -> bool {
        queue.turn(run, now) == Ok(Turn::Begun("quick-1".to_owned()))
    }

    fn quick(queue: &Queue, class: Class, now: u64) -> (Request, File) {
        queue.add("quick-1", class, now).expect("a request")
    }

    #[test]
    fn four_quick_runs_share_a_turn_and_nothing_else_runs_beside_them() {
        let (_home, queue) = queue();
        let (validation, _alive) = add(&queue, Class::Validation, 0);
        assert!(begins(&queue, &validation, 0));
        let runs: Vec<_> = [Class::Quick, Class::Quick, Class::Quick, Class::Urgent]
            .into_iter()
            .map(|class| quick(&queue, class, 0))
            .collect();
        let (heavy, _heavy_alive) = add(&queue, Class::Heavy, 0);
        for (run, _) in &runs {
            assert!(waits(&queue, run, 0), "a validation runs");
        }
        assert_eq!(queue.quick_runs(), Ok(Some(0)));
        validation.end("PASS\n").expect("end");
        assert!(waits(&queue, &runs[0].0, 0), "the urgent one is first");
        for (run, _) in runs.iter().rev() {
            // The two that wait before the second of the list begin first.
            let _ = queue.turn(run, 0);
        }
        for (run, _) in &runs {
            assert!(began(&queue, run, 0));
        }
        assert_eq!(queue.quick_runs(), Ok(Some(4)));
        let held = queue.lock().expect("the lock");
        assert_eq!(queue.quick_runs(), Ok(None), "it doesn't wait");
        drop(held);
        let (fifth, _fifth_alive) = quick(&queue, Class::Repair, 0);
        let (repair, _repair_alive) = add(&queue, Class::Repair, 0);
        for other in [&fifth, &repair, &heavy] {
            assert!(waits(&queue, other, 0), "four run");
        }
        runs[1].0.end("PASS\n").expect("end");
        assert_eq!(queue.quick_runs(), Ok(Some(3)));
        assert!(waits(&queue, &repair, 0), "three run");
        assert!(began(&queue, &fifth, 0));
    }

    #[test]
    fn a_stream_of_quick_runs_holds_no_validation_back_for_long() {
        let (_home, queue) = queue();
        let (running, _running_alive) = quick(&queue, Class::Quick, 0);
        assert!(began(&queue, &running, 0));
        let (heavy, _heavy_alive) = add(&queue, Class::Heavy, 0);
        let (validation, _alive) = add(&queue, Class::Validation, 0);
        let (early, _early_alive) = quick(&queue, Class::Quick, 9);
        let (late, _late_alive) = quick(&queue, Class::Quick, 9);
        assert!(began(&queue, &early, VALIDATION_WAITS_S - 1));
        assert!(waits(&queue, &late, VALIDATION_WAITS_S));
        running.end("PASS\n").expect("end");
        early.end("PASS\n").expect("end");
        assert!(
            waits(&queue, &validation, HEAVY_WAITS_S),
            "after the heavy run"
        );
        assert!(waits(&queue, &heavy, HEAVY_WAITS_S - 1));
        assert!(begins(&queue, &validation, HEAVY_WAITS_S - 1));
    }

    /// What a larch-validate that knows no quick runs reads is a validation. With a
    /// number that it doesn't know, its urgent request and a quick run would wait for
    /// each other.
    #[test]
    fn a_quick_run_is_a_validation_for_those_who_know_no_quick_runs() {
        let (_home, queue) = queue();
        let (run, _alive) = quick(&queue, Class::Quick, 7);
        let text = fs::read_to_string(run.path("class")).expect("its class");
        assert_eq!(text, "4 7");
        assert_eq!(run.class(), Some((Class::Quick, 7)));
        let (other, _other_alive) = add(&queue, Class::Validation, 7);
        assert_eq!(other.class(), Some((Class::Validation, 7)));
    }

    /// The heavy runs of an evening waited over half an hour, and then all of them went
    /// before the validations, one after the other.
    #[test]
    fn no_heavy_run_follows_on_another_while_a_validation_waits() {
        let (_home, queue) = queue();
        let (begun, begun_alive) = add(&queue, Class::Heavy, 0);
        assert!(begins(&queue, &begun, 0));
        let heavy: Vec<_> = (0..2).map(|_| add(&queue, Class::Heavy, 0)).collect();
        let now = HEAVY_WAITS_S;
        let (first, _first_alive) = add(&queue, Class::Validation, now);
        let (second, _second_alive) = add(&queue, Class::Validation, now);
        let (run, _run_alive) = quick(&queue, Class::Quick, now);
        begun.end("PASS\n").expect("end");
        drop(begun_alive);
        // More clean-ups than ended requests are kept.
        for _ in 0..=KEPT + 1 {
            let (clean, _clean_alive) = add(&queue, Class::CleanUp, now);
            assert!(begins(&queue, &clean, now));
            clean.end("PASS\n").expect("end");
        }
        assert!(!begun.directory.exists(), "its result is no longer kept");
        for (one, _) in &heavy {
            assert!(waits(&queue, one, now), "a clean-up is no turn");
        }
        assert!(
            waits(&queue, &run, now),
            "it was asked after the heavy runs"
        );
        assert!(begins(&queue, &first, now));
        first.end("PASS\n").expect("end");
        assert!(
            waits(&queue, &second, now),
            "the heavy run has its turn too"
        );
        assert!(begins(&queue, &heavy[0].0, now));
        heavy[0].0.end("PASS\n").expect("end");
        assert!(waits(&queue, &heavy[1].0, now));
        assert!(begins(&queue, &second, now));
        second.end("PASS\n").expect("end");
        assert!(begins(&queue, &heavy[1].0, now));
    }

    /// Such a validation waits for a heavy run that has waited long, and a request
    /// without a class waits for all that were asked before it. If the heavy run waited
    /// for them, the queue would stand still.
    #[test]
    fn a_heavy_run_waits_for_nothing_that_waits_for_it() {
        for older in ["alternates", "class"] {
            let (_home, queue) = queue();
            let (first, _first_alive) = add(&queue, Class::Heavy, 0);
            assert!(begins(&queue, &first, 0));
            let (next, _next_alive) = add(&queue, Class::Heavy, 0);
            let (old, _old_alive) = add(&queue, Class::Validation, HEAVY_WAITS_S);
            let (new, _new_alive) = add(&queue, Class::Validation, HEAVY_WAITS_S);
            fs::remove_file(old.path(older)).expect("of an older larch-validate");
            first.end("PASS\n").expect("end");
            assert!(waits(&queue, &new, HEAVY_WAITS_S), "{older}");
            assert!(begins(&queue, &next, HEAVY_WAITS_S), "{older}");
        }
    }

    #[test]
    fn what_a_run_started_is_within_its_turn() {
        let (_home, queue) = queue();
        let (run, alive) = add(&queue, Class::Validation, 0);
        let me = std::process::id();
        let below = |parent| {
            let host = FakeHost::default();
            let make = process(70, 1, 70, "make");
            host.show(&[
                make,
                process(71, 70, 70, "sh"),
                process(me, parent, me, "x"),
            ]);
            queue.is_within_a_turn(&host).expect("processes")
        };
        let make = process(70, 1, 70, "make");
        children::record(&run.directory, &[make]).expect("a record");
        assert!(!below(71), "it has no turn yet");
        assert!(begins(&queue, &run, 0));
        assert!(below(71) && !below(1));
        for old in ["class", "began"] {
            fs::remove_file(run.path(old)).expect("a file");
        }
        assert!(below(71), "a run from before the classes");
        drop(alive);
        assert!(!below(71), "a dead run has no turn");
    }

    /// Many agents ask for quick runs, and nobody reads their results here.
    #[test]
    fn quick_runs_push_out_no_result_of_a_validation() {
        let (_home, queue) = queue();
        let (judged, alive) = add(&queue, Class::Validation, 0);
        judged.end("PASS\n").expect("end");
        drop(alive);
        for _ in 0..KEPT + 5 {
            drop(quick(&queue, Class::Quick, 0));
        }
        assert!(judged.status().is_some());
        assert_eq!(queue.requests().expect("requests").len(), 2);
    }

    fn waits(queue: &Queue, request: &Request, now: u64) -> bool {
        matches!(queue.turn(request, now), Ok(Turn::Waits(_)))
    }

    #[test]
    fn requests_of_a_class_take_turns_in_the_order_asked() {
        let (_home, queue) = queue();
        let (first, first_alive) = add(&queue, Class::Validation, 0);
        let (second, _second_alive) = add(&queue, Class::Validation, 0);
        assert!(waits(&queue, &second, 0));
        assert!(begins(&queue, &first, 0));
        assert!(waits(&queue, &second, 0));

        fs::write(first.path("children"), "1\tnow").expect("children");
        drop(first_alive);
        assert_eq!(queue.turn(&second, 0), Ok(Turn::Left(vec![first.clone()])));
        fs::remove_file(first.path("children")).expect("stopped");
        assert!(begins(&queue, &second, 0));
    }

    #[test]
    fn a_result_does_not_give_the_turn_away_while_programs_are_left() {
        let (_home, queue) = queue();
        let (first, first_alive) = add(&queue, Class::Validation, 0);
        let (second, _second_alive) = add(&queue, Class::Validation, 0);
        assert!(begins(&queue, &first, 0));
        fs::write(first.path("children"), "1\tnow").expect("children");
        first.end("FAIL they still run\n").expect("end");
        assert!(waits(&queue, &second, 0));

        drop(first_alive);
        assert_eq!(queue.turn(&second, 0), Ok(Turn::Left(vec![first.clone()])));
        fs::remove_file(first.path("children")).expect("stopped");
        assert!(begins(&queue, &second, 0));
    }

    #[test]
    fn the_most_urgent_class_goes_first_but_ends_nothing_under_way() {
        let (_home, queue) = queue();
        let (running, _running_alive) = add(&queue, Class::Heavy, 0);
        assert!(begins(&queue, &running, 0));
        let mut waiting: Vec<_> = Class::EACH
            .into_iter()
            .rev()
            .map(|class| match class {
                Class::Quick => quick(&queue, class, 0),
                _ => add(&queue, class, 0),
            })
            .collect();
        for (request, _) in &waiting {
            assert!(waits(&queue, request, 0));
        }
        let (urgent, _) = &waiting[3];
        let words = "waiting for its turn as an urgent validation, 3 before it: a heavy run or \
                     measurement, a repair of main, a clean-up";
        assert_eq!(queue.turn(urgent, 0), Ok(Turn::Waits(words.to_owned())));

        running.end("PASS\n").expect("end");
        while let Some((next, _alive)) = waiting.pop() {
            for (other, _) in &waiting {
                assert!(waits(&queue, other, 0));
            }
            assert!(matches!(queue.turn(&next, 0), Ok(Turn::Begun(_))));
            for (other, _) in &waiting {
                assert!(waits(&queue, other, 0), "it runs");
            }
            next.end("PASS\n").expect("end");
        }
    }

    #[test]
    fn a_heavy_run_counts_as_a_validation_after_half_an_hour() {
        let (_home, queue) = queue();
        let (heavy, _heavy_alive) = add(&queue, Class::Heavy, 0);
        let (validation, _validation_alive) = add(&queue, Class::Validation, 5);
        assert!(waits(&queue, &heavy, HEAVY_WAITS_S - 1));
        assert!(waits(&queue, &validation, HEAVY_WAITS_S));
        let (urgent, _urgent_alive) = add(&queue, Class::Urgent, HEAVY_WAITS_S);
        assert!(waits(&queue, &heavy, HEAVY_WAITS_S));
        urgent.end("PASS\n").expect("end");
        assert!(begins(&queue, &heavy, HEAVY_WAITS_S));
    }

    /// An older larch-validate starts as soon as every lower number has ended.
    #[test]
    fn nothing_passes_a_request_of_an_older_larch_validate() {
        let (_home, queue) = queue();
        let (heavy, _heavy_alive) = add(&queue, Class::Heavy, 0);
        let (older, _older_alive) = add(&queue, Class::Validation, 0);
        fs::remove_file(older.path("class")).expect("no class");
        let (repair, _repair_alive) = add(&queue, Class::Repair, 0);
        assert!(waits(&queue, &repair, 0));
        assert!(begins(&queue, &heavy, 0));
        heavy.end("PASS\n").expect("end");
        assert!(waits(&queue, &repair, 0), "the older one runs now");
        older.end("PASS\n").expect("end");
        assert!(begins(&queue, &repair, 0));
    }

    #[test]
    fn an_equal_or_later_request_can_only_raise_the_class() {
        let (_home, queue) = queue();
        let (request, _alive) = add(&queue, Class::Validation, 7);
        ask(&request, "1", "mine");
        request.raise(Class::Urgent).expect("raised");
        assert_eq!(request.class(), Some((Class::Urgent, 7)));
        request.raise(Class::Validation).expect("kept");
        let renewed = |class| {
            queue
                .renewed("mine", "x", class, &|_| Ok(()))
                .expect("renewed")
        };
        assert!(renewed(Class::Heavy).is_some());
        assert_eq!(request.class(), Some((Class::Urgent, 7)));
        assert!(renewed(Class::Repair).is_some());
        assert_eq!(request.class(), Some((Class::Repair, 7)));

        let (running, _running_alive) = add(&queue, Class::Validation, 7);
        fs::write(running.path("began"), "").expect("begun");
        running.raise(Class::Repair).expect("kept");
        assert_eq!(running.class(), Some((Class::Validation, 7)));
    }

    /// The worker of a request that has begun goes on as the program of a later
    /// commit, and asks for its turn again.
    #[test]
    fn a_turn_that_has_come_is_kept_when_a_repair_is_asked_for() {
        let (_home, queue) = queue();
        let (request, _alive) = add(&queue, Class::Validation, 0);
        ask(&request, "1", "mine");
        // Whatever fails on the way, it stays the earlier one's.
        let fails = |_: &Request| Err("no space".to_owned());
        let why = queue.renewed("mine", "later", Class::Validation, &fails);
        assert_eq!(why, Err("no space".to_owned()));
        assert!(!request.path("wanted").exists());
        let later = queue.renewed("mine", "later", Class::Validation, &|_| Ok(()));
        let later = later.expect("renewed").expect("the one that waits");
        let turn = || Ok(Turn::Begun("later".to_owned()));
        assert_eq!(queue.turn(&request, 0), turn());
        let (repair, _repair_alive) = add(&queue, Class::Repair, 0);
        assert_eq!(queue.turn(&later, 0), turn());
        assert!(waits(&queue, &repair, 0));
    }

    fn ask(request: &Request, pid: &str, asker: &str) {
        fs::write(request.path("askers").join(pid), asker).expect("an asker");
    }

    #[test]
    fn a_later_commit_of_a_branch_keeps_the_place_of_the_one_that_waits() {
        let (_home, queue) = queue();
        let (request, _alive) = queue.add("one", Class::Validation, 0).expect("one");
        ask(&request, "1", "mine");
        let (other, _other_alive) = queue.add("other", Class::Validation, 0).expect("other");
        ask(&other, "2", "another");
        assert_eq!(
            queue.renewed("a third", "two", Class::Validation, &|_| Ok(())),
            Ok(None)
        );

        let renewed = queue
            .renewed("mine", "two", Class::Validation, &|_| Ok(()))
            .expect("renewed");
        let renewed = renewed.expect("the one that waits");
        assert_eq!(renewed.directory, request.directory);
        assert!(waits(&queue, &other, 0));
        // Only who asks for the later commit shares it.
        assert_eq!(queue.live("one"), Ok(None));
        assert_eq!(queue.live("two"), Ok(Some(renewed)));
        // And back again.
        queue
            .renewed("mine", "one", Class::Validation, &|_| Ok(()))
            .expect("renewed");
        assert_eq!(queue.live("one"), Ok(Some(request.clone())));
        assert_eq!(queue.turn(&request, 0), Ok(Turn::Begun("one".to_owned())));
        assert_eq!(
            queue.renewed("mine", "two", Class::Validation, &|_| Ok(())),
            Ok(None),
            "it has begun"
        );
        other.end("MACHINE\n").expect("an end");
        assert_eq!(queue.turn(&other, 0), Ok(Turn::Ended));
    }

    #[test]
    fn a_commit_that_another_wants_too_is_kept() {
        let (_home, queue) = queue();
        let (request, alive) = queue.add("one", Class::Validation, 0).expect("one");
        let renewed = || {
            queue
                .renewed("mine", "two", Class::Validation, &|_| Ok(()))
                .expect("renewed")
                .is_some()
        };
        assert!(!renewed(), "an older larch asked");
        ask(&request, "1", "mine");
        ask(&request, "2", "another");
        assert!(!renewed(), "another asked too");
        ask(&request, "2", "mine");
        assert!(renewed());
        drop(alive);
        assert!(!renewed(), "its worker is dead");
    }

    #[test]
    fn an_equal_request_is_shared_only_while_it_is_under_way() {
        let (_home, queue) = queue();
        let (first, alive) = queue.add("same", Class::Validation, 0).expect("first");
        assert_eq!(queue.live("same").expect("live"), Some(first.clone()));
        assert_eq!(queue.live("other").expect("live"), None);
        first.end("PASS\n").expect("end");
        first.end("FAIL\n").expect("a second end changes nothing");
        assert_eq!(first.status().as_deref(), Some("PASS\n"));
        assert_eq!(queue.live("same").expect("live"), None);
        drop(alive);

        let (_second, alive) = queue.add("same", Class::Validation, 0).expect("second");
        drop(alive);
        assert_eq!(queue.live("same").expect("live"), None, "its worker died");
    }

    #[test]
    fn old_requests_are_removed_but_not_what_still_has_programs() {
        let (_home, queue) = queue();
        let (kept, alive) = queue
            .add("children", Class::Validation, 0)
            .expect("request");
        fs::write(kept.path("children"), "1\tnow").expect("children");
        drop(alive);
        for _ in 0..KEPT + 5 {
            drop(queue.add("x", Class::Validation, 0).expect("request"));
        }
        let left = queue.requests().expect("requests");
        assert_eq!(left.first(), Some(&kept));
        assert_eq!(left.len(), KEPT + 2);
    }

    #[test]
    fn a_result_is_kept_however_many_requests_wait() {
        let (_home, queue) = queue();
        let (judged, alive) = queue.add("judged", Class::Validation, 0).expect("request");
        let mut waiting = Vec::new();
        for _ in 0..KEPT + 5 {
            waiting.push(queue.add("x", Class::Validation, 0).expect("request"));
        }
        fs::write(judged.path("status"), "PASS").expect("status");
        drop(alive);
        let (_, _alive) = queue.add("next", Class::Validation, 0).expect("request");
        assert_eq!(judged.status().as_deref(), Some("PASS"));
        assert_eq!(queue.requests().expect("requests").len(), waiting.len() + 2);
    }

    #[test]
    fn the_last_to_end_is_kept_though_it_was_asked_first() {
        let (_home, queue) = queue();
        let (judged, alive) = queue.add("judged", Class::Validation, 0).expect("request");
        for _ in 0..KEPT + 5 {
            drop(queue.add("x", Class::Validation, 0).expect("request"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        judged.end("PASS").expect("end");
        drop(alive);
        let (_, _alive) = queue.add("next", Class::Validation, 0).expect("request");
        assert_eq!(judged.status().as_deref(), Some("PASS"));
        assert_eq!(queue.requests().expect("requests").len(), KEPT + 1);
    }
}
