//! The requests of all clones on this machine, in the order they were asked.
//!
//! `~/.cache/larch-validate/requests/<number>-<identity>/` is one request:
//!
//! - `alive`: locked by the request's worker for its whole life. The system
//!   frees the lock when the worker ends in any way, so no pid is ever trusted.
//! - `status`: the result, written whole and once. Its first word is `PASS`,
//!   `FAIL` or `MACHINE`.
//! - `askers/`: the clone, branch and settings of each asker.
//! - `wanted`: the identity it has now, if its asker went on to a later commit.
//! - `began`: its turn has come, so its commit stays.
//! - `progress`, `logs/`, `children`, `deadlines/`, `keep/`: see their writers.

use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const KEPT: usize = 20;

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

/// The larch-validate of the later commit that a request is for now, in its
/// directory. The one in the clone can be built anew before the turn comes.
pub fn program_of(identity: &str) -> String {
    format!("larch-validate-{identity}")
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

    /// Add a request at the end. The caller holds `lock`, and gives the
    /// returned `alive` lock to the worker it starts.
    pub fn add(&self, identity: &str) -> Result<(Request, File), String> {
        let requests = self.requests()?;
        let mut ended = Vec::new();
        for old in &requests {
            if !old.is_alive()? && !old.path("children").exists() {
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
        for part in ["logs", "askers", "deadlines", "keep", "prs"] {
            fs::create_dir_all(directory.join(part)).map_err(|error| error.to_string())?;
        }
        let request = Request::at(directory).ok_or("a request without a number")?;
        let alive =
            try_lock(&request.path("alive"))?.ok_or("another worker has the new request")?;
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
    /// went on to a later commit of its branch. It keeps its place and its worker.
    /// The caller holds `lock`.
    pub fn renewed(&self, asker: &str, identity: &str) -> Result<Option<Request>, String> {
        for old in self.requests()? {
            if old.status().is_none()
                && !old.path("began").exists()
                && old.is_only_of(asker)
                && old.is_alive()?
            {
                let program = old.path(&program_of(identity));
                std::env::current_exe()
                    .and_then(|myself| fs::copy(myself, &program))
                    .map_err(|error| format!("{}: {error}", program.display()))?;
                write_whole(&old.path("wanted"), identity)?;
                return Ok(Request::at(old.directory));
            }
        }
        Ok(None)
    }

    /// Fix what a request is to judge, now that its turn has come: its identity.
    /// There is none if somebody has ended it meanwhile.
    pub fn begin(&self, request: &Request) -> Result<Option<String>, String> {
        let _lock = self.lock()?;
        let now = Request::at(request.directory.clone()).ok_or("no request directory")?;
        if now.status().is_some() {
            return Ok(None);
        }
        write_whole(&now.path("began"), "")?;
        Ok(Some(now.identity))
    }

    /// Whether every request asked before this one has ended. The dead ones
    /// among them are returned, for their programs have to be stopped first. One
    /// that has a result but could not stop its programs holds the turn until its
    /// worker is dead too.
    pub fn turn(&self, request: &Request) -> Result<(bool, Vec<Request>), String> {
        let mut dead = Vec::new();
        for earlier in self.requests()? {
            if earlier.directory >= request.directory {
                break;
            }
            if earlier.is_alive()? {
                if earlier.status().is_none() || earlier.path("children").exists() {
                    return Ok((false, dead));
                }
            } else if earlier.path("children").exists() {
                dead.push(earlier);
            }
        }
        Ok((true, dead))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Home;

    fn queue() -> (Home, Queue) {
        let home = Home::new(tempfile::tempdir().expect("home"));
        let queue = Queue::open(home.path().join("state")).expect("queue");
        (home, queue)
    }

    #[test]
    fn requests_take_turns_in_the_order_asked() {
        let (_home, queue) = queue();
        let (first, first_alive) = queue.add("one").expect("first");
        let (second, _second_alive) = queue.add("two").expect("second");
        assert_eq!(queue.turn(&first).expect("turn"), (true, vec![]));
        assert_eq!(queue.turn(&second).expect("turn"), (false, vec![]));

        fs::write(first.path("children"), "1\tnow").expect("children");
        drop(first_alive);
        assert_eq!(queue.turn(&second).expect("turn"), (true, vec![first]));
    }

    #[test]
    fn a_result_does_not_give_the_turn_away_while_programs_are_left() {
        let (_home, queue) = queue();
        let (first, first_alive) = queue.add("one").expect("first");
        let (second, _second_alive) = queue.add("two").expect("second");
        fs::write(first.path("children"), "1\tnow").expect("children");
        first.end("FAIL they still run\n").expect("end");
        assert_eq!(queue.turn(&second).expect("turn"), (false, vec![]));

        drop(first_alive);
        assert_eq!(
            queue.turn(&second).expect("turn"),
            (true, vec![first.clone()])
        );
        fs::remove_file(first.path("children")).expect("stopped");
        assert_eq!(queue.turn(&second).expect("turn"), (true, vec![]));
    }

    fn ask(request: &Request, pid: &str, asker: &str) {
        fs::write(request.path("askers").join(pid), asker).expect("an asker");
    }

    #[test]
    fn a_later_commit_of_a_branch_keeps_the_place_of_the_one_that_waits() {
        let (_home, queue) = queue();
        let (request, _alive) = queue.add("one").expect("one");
        ask(&request, "1", "mine");
        let (other, _other_alive) = queue.add("other").expect("other");
        ask(&other, "2", "another");
        assert_eq!(queue.renewed("a third", "two"), Ok(None));

        let renewed = queue.renewed("mine", "two").expect("renewed");
        let renewed = renewed.expect("the one that waits");
        assert_eq!(renewed.directory, request.directory);
        assert_eq!(queue.turn(&other), Ok((false, vec![])));
        // Only who asks for the later commit shares it.
        assert_eq!(queue.live("one"), Ok(None));
        assert_eq!(queue.live("two"), Ok(Some(renewed)));
        // And back again.
        queue.renewed("mine", "one").expect("renewed");
        assert_eq!(queue.live("one"), Ok(Some(request.clone())));
        assert_eq!(queue.begin(&request), Ok(Some("one".to_owned())));
        assert_eq!(queue.renewed("mine", "two"), Ok(None), "it has begun");
        other.end("MACHINE\n").expect("an end");
        assert_eq!(queue.begin(&other), Ok(None), "it has ended");
    }

    #[test]
    fn a_commit_that_another_wants_too_is_kept() {
        let (_home, queue) = queue();
        let (request, alive) = queue.add("one").expect("one");
        let renewed = || queue.renewed("mine", "two").expect("renewed").is_some();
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
        let (first, alive) = queue.add("same").expect("first");
        assert_eq!(queue.live("same").expect("live"), Some(first.clone()));
        assert_eq!(queue.live("other").expect("live"), None);
        first.end("PASS\n").expect("end");
        first.end("FAIL\n").expect("a second end changes nothing");
        assert_eq!(first.status().as_deref(), Some("PASS\n"));
        assert_eq!(queue.live("same").expect("live"), None);
        drop(alive);

        let (_second, alive) = queue.add("same").expect("second");
        drop(alive);
        assert_eq!(queue.live("same").expect("live"), None, "its worker died");
    }

    #[test]
    fn old_requests_are_removed_but_not_what_still_has_programs() {
        let (_home, queue) = queue();
        let (kept, alive) = queue.add("children").expect("request");
        fs::write(kept.path("children"), "1\tnow").expect("children");
        drop(alive);
        for _ in 0..KEPT + 5 {
            drop(queue.add("x").expect("request"));
        }
        let left = queue.requests().expect("requests");
        assert_eq!(left.first(), Some(&kept));
        assert_eq!(left.len(), KEPT + 2);
    }

    #[test]
    fn a_result_is_kept_however_many_requests_wait() {
        let (_home, queue) = queue();
        let (judged, alive) = queue.add("judged").expect("request");
        let mut waiting = Vec::new();
        for _ in 0..KEPT + 5 {
            waiting.push(queue.add("x").expect("request"));
        }
        fs::write(judged.path("status"), "PASS").expect("status");
        drop(alive);
        let (_, _alive) = queue.add("next").expect("request");
        assert_eq!(judged.status().as_deref(), Some("PASS"));
        assert_eq!(queue.requests().expect("requests").len(), waiting.len() + 2);
    }

    #[test]
    fn the_last_to_end_is_kept_though_it_was_asked_first() {
        let (_home, queue) = queue();
        let (judged, alive) = queue.add("judged").expect("request");
        for _ in 0..KEPT + 5 {
            drop(queue.add("x").expect("request"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        judged.end("PASS").expect("end");
        drop(alive);
        let (_, _alive) = queue.add("next").expect("request");
        assert_eq!(judged.status().as_deref(), Some("PASS"));
        assert_eq!(queue.requests().expect("requests").len(), KEPT + 1);
    }
}
