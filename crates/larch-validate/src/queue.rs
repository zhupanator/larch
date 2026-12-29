//! The requests of all clones on this machine, in the order they were asked.
//!
//! `~/.cache/larch-validate/requests/<number>-<identity>/` is one request:
//!
//! - `alive`: locked by the request's worker for its whole life. The system
//!   frees the lock when the worker ends in any way, so no pid is ever trusted.
//! - `status`: the result, written whole and once. Its first word is `PASS`,
//!   `FAIL` or `MACHINE`.
//! - `progress`, `logs/`, `children`, `deadlines/`, `keep/`: see their writers.

use std::fs::{self, File, TryLockError};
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
        let identity = identity.to_owned();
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
        for old in requests.iter().rev().skip(KEPT) {
            if !old.is_alive()? && !old.path("children").exists() {
                // What stays is tried again at the next request.
                let _ = fs::remove_dir_all(&old.directory);
            }
        }
        let last = requests
            .last()
            .and_then(|request| request.directory.file_name()?.to_str()?.split('-').next())
            .and_then(|number| number.parse::<u64>().ok())
            .unwrap_or(0);
        let name = format!("{:012}-{identity}", last + 1);
        let directory = self.root.join("requests").join(name);
        for part in ["logs", "deadlines", "keep", "prs"] {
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

    /// Whether every request asked before this one has ended. The dead ones
    /// among them are returned, for their programs have to be stopped first.
    pub fn turn(&self, request: &Request) -> Result<(bool, Vec<Request>), String> {
        let mut dead = Vec::new();
        for earlier in self.requests()? {
            if earlier.directory >= request.directory {
                break;
            }
            if earlier.is_alive()? {
                if earlier.status().is_none() {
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
}
