//! The machine's places for child issues at work (#10674): the one file of all
//! runs of this user, and the proof that a place's work is over.
//!
//! A run calls [`Register::renew`] whenever it is about to begin work, and at its
//! end: with what it has at work, and what it would like to begin. That is all it
//! has to do. What a run that broke off left is taken out by the others.

use crate::{
    bgjob_commands::entries_left_under,
    implement_epic_commands::{
        bindings::{bgjob_registry_root, process_host},
        round_files::write_durable,
        step_places::agents_gone,
    },
    run_and_debug_commands::review::made_and_held,
};
use larch_core::{
    issue_places::{Asker, Entry, Places, Work},
    read_optional_text, validate_process_identity,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

const FILE: &str = "places.json";

/// For so many seconds what a run wrote of its own work is taken for true. Its
/// session writes it again every few minutes, as long as it goes on.
const TRUSTED_SECONDS: i64 = 600;

/// The names of the jobs that don't work on an issue: they wait for the forge, or
/// delete what is left of an issue that is over.
const IDLE_JOBS: [&str; 3] = ["land-", "post-merge-", "clean-"];

/// Whether `job` is none that works on its issue.
pub fn is_idle(job: &str) -> bool {
    IDLE_JOBS.iter().any(|name| job.starts_with(name))
}

/// What may still work on an issue in a job registered by `dir`, and whether that
/// was seen: else the jobs could not be read.
#[must_use]
pub fn jobs_at_work(dir: &Path) -> Option<(bool, String)> {
    let (jobs, unread) = entries_left_under(dir, &bgjob_registry_root());
    let job = jobs.iter().find(|job| !is_idle(&job.step));
    job.map(|job| (true, format!("its job {} may still run", job.step)))
        .or_else(|| unread.map(|why| (false, format!("its jobs can't be read: {why}"))))
}

/// What one call of [`Register::renew`] gave.
pub struct Turn {
    /// The names of the run's work that has a place.
    pub places: BTreeSet<String>,
    /// The places of runs that aren't heard of any more, and why each is kept.
    pub kept: Vec<String>,
}

/// The places of this machine.
pub struct Register {
    dir: PathBuf,
    total: usize,
}

impl Register {
    /// Those in `dir`, `total` of them.
    #[must_use]
    pub const fn new(dir: PathBuf, total: usize) -> Self {
        Self { dir, total }
    }

    /// Write anew what `asker` has at work and what it wants to begin, and say what
    /// of it has a place now. Called again with the same, it changes nothing but
    /// the time. What has none is asked for again by the next call.
    ///
    /// # Errors
    /// The file can't be read or written.
    pub fn renew(
        &self,
        asker: &Asker,
        (at_work, wants): (&[Work], &[Work]),
        now: i64,
    ) -> Result<Turn, String> {
        let renew = |gone: &[Entry]| {
            self.change(|places| {
                places.drop_gone(gone);
                places.renew(asker, (at_work, wants), self.total, now);
                places.clone()
            })
        };
        let mut places = renew(&[])?;
        let mut names = places.names(&asker.of);
        let mut kept = Vec::new();
        let lacks = |names: &BTreeSet<String>| wants.iter().any(|work| !names.contains(&work.name));
        if lacks(&names) && places.taken().count() >= self.total {
            // Only now the proofs are worth their time. The file isn't held meanwhile.
            let mut gone = Vec::new();
            for entry in places.taken().filter(|entry| entry.asker.of != asker.of) {
                match is_over(entry, now) {
                    Over::Yes => gone.push(entry.clone()),
                    Over::No => {}
                    Over::Untold(why) => kept.push(format!(
                        "{} of {} keeps its place: {why}",
                        entry.work.name, entry.asker.of
                    )),
                }
            }
            if !gone.is_empty() {
                places = renew(&gone)?;
                names = places.names(&asker.of);
            }
        }
        Ok(Turn {
            places: names,
            kept,
        })
    }

    /// Change the places under their lock.
    fn change<T>(&self, change: impl FnOnce(&mut Places) -> T) -> Result<T, String> {
        let file = self.dir.join(FILE);
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
        let _held = made_and_held(&self.dir)?;
        let text = read_optional_text(&file)?;
        let mut places = text.map_or_else(Places::default, |text| {
            // Each run writes its own part again with its next call.
            serde_json::from_str(&text).unwrap_or_else(|why| {
                eprintln!("{}, so it is made anew", failed(&why));
                Places::default()
            })
        });
        let changed = change(&mut places);
        let text = serde_json::to_string_pretty(&places).map_err(|error| failed(&error))?;
        write_durable(&self.dir, FILE, text.as_bytes(), None)?;
        Ok(changed)
    }
}

enum Over {
    Yes,
    No,
    /// Its run isn't heard of, and this is why its work isn't proven to be over.
    Untold(String),
}

/// Whether the work that has the place of `entry`, another run's, is over.
fn is_over(entry: &Entry, now: i64) -> Over {
    let host = process_host();
    let mut processes = entry.asker.process.iter().chain(&entry.earlier);
    let is_gone = entry.asker.process.is_some()
        && processes.all(|process| validate_process_identity(&*host, process).proves_gone(process));
    if !is_gone && now - entry.seen < TRUSTED_SECONDS {
        return Over::No;
    }
    if let Some((_, why)) = entry.work.jobs.iter().find_map(|dir| jobs_at_work(dir)) {
        return Over::Untold(why);
    }
    // Agents end with the process that they run in.
    let agents = match &entry.work.run {
        _ if is_gone => Ok(()),
        Some(run) => agents_gone(run, &entry.work.name),
        None => Err("its session may still run".to_owned()),
    };
    agents.map_or_else(Over::Untold, |()| Over::Yes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic_commands::bindings::{set_test_processes, set_test_var};
    use larch_core::read_live_process_identity;
    use larch_test_support::{FAKE_DAEMON_PID, FakeProcesses, OnTerm};
    use std::{fs, sync::Arc};

    fn work(dir: &Path, name: &str) -> Work {
        Work {
            name: name.to_owned(),
            jobs: vec![dir.join(name)],
            run: None,
            begun: false,
            left: false,
        }
    }

    /// As `/implement` would: one issue, its session's process and its directory.
    #[test]
    fn one_call_takes_a_place_and_the_end_of_the_process_gives_it_back() {
        let root = tempfile::tempdir().expect("a directory");
        let dir = root.path();
        let registry = dir.join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        let processes = Arc::new(FakeProcesses::holding_job());
        set_test_processes(Some(processes.clone()));
        let register = Register::new(dir.join("places"), 1);
        let pid = processes.start(dir, OnTerm::Ends);
        let asker = |of: &str, pid| Asker {
            of: of.to_owned(),
            process: read_live_process_identity(&*process_host(), pid, ""),
        };
        let first = asker("one", pid);
        let second = asker("two", FAKE_DAEMON_PID);
        assert!(first.process.is_some() && second.process.is_some());
        let ask = |asker: &Asker, name: &str, now| {
            let turn = register.renew(asker, (&[], &[work(dir, name)]), now);
            let turn = turn.expect("a turn");
            (turn.places.contains(name), turn.kept)
        };
        assert_eq!(ask(&first, "a", 0), (true, Vec::new()));
        assert_eq!(ask(&second, "b", 1), (false, Vec::new()));
        // It isn't heard of for long, but its process lives.
        let (has, kept) = ask(&second, "b", TRUSTED_SECONDS);
        assert!(!has);
        assert_eq!(
            kept,
            ["a of one keeps its place: its session may still run"]
        );
        processes.end(pid);
        assert_eq!(ask(&second, "b", 2), (true, Vec::new()));
        // Its own word at its end.
        register.renew(&second, (&[], &[]), 3).expect("an end");
        assert_eq!(ask(&first, "a", 3), (true, Vec::new()));
        set_test_processes(None);
    }

    #[test]
    fn a_damaged_file_is_made_anew_from_what_is_at_work() {
        let root = tempfile::tempdir().expect("a directory");
        let dir = root.path();
        let register = Register::new(dir.join("places"), 1);
        let of = |of: &str| Asker {
            of: of.to_owned(),
            process: None,
        };
        let (a, b) = ([work(dir, "a")], [work(dir, "b")]);
        register.renew(&of("x"), (&a, &[]), 0).expect("a turn");
        fs::write(dir.join("places").join(FILE), "{\"entries\": [").expect("damage");
        let turn = register.renew(&of("x"), (&a, &[]), 1).expect("a turn");
        assert!(turn.places.contains("a"));
        let turn = register.renew(&of("y"), (&[], &b), 2).expect("a turn");
        assert!(turn.places.is_empty());
    }

    #[test]
    fn two_runs_that_ask_at_once_get_one_last_place() {
        let root = tempfile::tempdir().expect("a directory");
        let dir = root.path();
        let ask = |of: String| {
            let register = Register::new(dir.join("places"), 3);
            let asker = Asker { of, process: None };
            let turn = register.renew(&asker, (&[], &[work(dir, "a")]), 0);
            turn.expect("a turn").places.len()
        };
        let had: usize = std::thread::scope(|scope| {
            let mut runs = Vec::new();
            for n in 0..8 {
                runs.push(scope.spawn(move || ask(n.to_string())));
            }
            runs.into_iter().map(|run| run.join().expect("a run")).sum()
        });
        assert_eq!(had, 3);
    }
}
