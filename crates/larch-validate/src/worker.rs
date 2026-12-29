//! One request, from its place in the queue to its result.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::checks::{self, BUILT, Places};
use crate::children;
use crate::fsevents::{self, Look};
use crate::git::{Checkout, Git};
use crate::host::{Host, Step};
use crate::pins::{DEADLINE_S, EXPECTED_RUN_S, MACHINE_RETRIES, MACHINE_WAIT_S, RESUME_PERCENT};
use crate::publish::closed;
use crate::queue::{Queue, Request, write_whole};
use crate::report;
use crate::run::{End, Failure, Report, Run, is_its_own, memory_kib};
use crate::suite::{Suite, Unlisted};

/// Exists while the machine is not fit for a validation, with the reason.
const HOLD: &str = "hold";
/// Names the check that the code failed. Any other failure says nothing of it.
pub const FAILED_CHECK: &str = "failed-check";
/// Asks the worker to stop, since nobody needs the result any more.
pub const CANCEL: &str = "cancel";
/// What failed besides the check that `status` names, for who waits here. No
/// second run has confirmed it, so it is in no text that is published.
pub const FAILED_TOO: &str = "failed-too";
const SIGN_OF_LIFE_S: u64 = 300;

/// Each name with its file's number and the time of its last change, or neither
/// if it is not there.
type Stamps = BTreeMap<PathBuf, Option<(u64, i64, i64)>>;

pub struct Settings {
    pub threads: u32,
    /// A measurement runs in full whatever receipt there is.
    pub measure: bool,
    pub memory_limit_kib: u64,
}

pub struct Worker<'a> {
    pub host: &'a dyn Host,
    pub queue: &'a Queue,
    pub request: Request,
    pub root: PathBuf,
    pub wanted: Checkout,
    pub settings: Settings,
    pub signs: Cell<(u32, u64)>,
}

/// Why a request ended without a pass.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// A check failed, or the request can't be answered.
    Failed(String),
    /// The machine needed protection, which says nothing about the code.
    Machine(String),
    /// A check was broken off or lacked something, which says nothing about the
    /// code either. Nothing has to wait for the memory.
    Broken(String),
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// The reason to start nothing, unless the memory has fallen since.
pub fn hold(host: &dyn Host, queue: &Queue, limit_kib: u64) -> Result<Option<String>, String> {
    let path = queue.root.join(HOLD);
    let Ok(why) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    if memory_kib(&host.processes()?) * 100 > limit_kib * RESUME_PERCENT {
        return Ok(Some(why));
    }
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(None),
    }
}

impl Worker<'_> {
    /// Do the request and write its status. The text is what a waiter prints.
    pub fn work(&self) -> Result<(), String> {
        let mut found = None;
        let status = match self.validate(&mut found) {
            Ok(how) => format!("PASS {how}\n"),
            Err(Stop::Failed(why)) => format!("FAIL {why}\n"),
            Err(Stop::Machine(why) | Stop::Broken(why)) => format!("MACHINE {why}\n"),
        };
        // A look that failed is not tried again.
        let found = found.map(|before| match before {
            Ok(before) => fsevents::line(Some(&before), &fsevents::look(self.host)),
            failed => fsevents::line(None, &failed),
        });
        if let Some(line) = &found {
            self.progress(line);
        }
        self.progress(status.lines().next().unwrap_or_default());
        let line = found.map_or_else(String::new, |line| format!("{line}\n"));
        self.request.end(&format!("{status}{line}"))?;
        if !line.is_empty()
            && let Err(why) = fsevents::keep(self.host, self.queue, &self.request, line.trim_end())
        {
            self.progress(&why);
        }
        self.start_checks(&status);
        if status.starts_with("PASS") {
            match self.git().prune(&self.wanted) {
                Ok(0) => {}
                Ok(count) => self.progress(&format!("removed {count} old receipts")),
                Err(why) => self.progress(&format!("removed no old receipts: {why}")),
            }
        }
        Ok(())
    }

    /// Start the check of each pull request that an asker named, once the code
    /// has passed. The worker for open pull requests confirms a failure first.
    fn start_checks(&self, status: &str) {
        for entry in fs::read_dir(self.request.path("prs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let Some(number) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            if !status.starts_with("PASS") {
                self.progress(&format!(
                    "no check of #{number}: the worker for open pull requests confirms a failure first"
                ));
                continue;
            }
            let started = report::start(&self.git(), number, &self.wanted.commit, "", None);
            self.progress(&started.map_or_else(
                |why| format!("the check of #{number} was not started: {why}"),
                |()| format!("started the check of #{number}"),
            ));
        }
    }

    fn cancelled(&self) -> bool {
        self.request.path(CANCEL).exists()
    }

    fn git(&self) -> Git<'_> {
        Git::new(self.host, &self.root)
    }

    /// `found` gets what is seen of `fseventsd` before the checks.
    fn validate(&self, found: &mut Option<Result<Look, String>>) -> Result<String, Stop> {
        self.unchanged()?;
        let mut paused = 0;
        self.wait_for_turn(&mut paused)?;
        let look = fsevents::look(self.host);
        self.progress(&fsevents::line(None, &look));
        *found = Some(look);
        let began = self.host.now();
        for attempt in 0..=MACHINE_RETRIES {
            match self.attempt(began) {
                Err(Stop::Machine(why)) => {
                    write_whole(&self.queue.root.join(HOLD), &why)?;
                    self.progress(&why);
                    if attempt == MACHINE_RETRIES {
                        return Err(self.give_up(&why)?);
                    }
                    self.pause(&why, &mut paused)?;
                }
                ended => return ended,
            }
        }
        Err(Stop::Failed(
            "the attempts ended without a result".to_owned(),
        ))
    }

    /// Use the receipt of the tree, or do every check and publish one.
    fn attempt(&self, began: u64) -> Result<String, Stop> {
        let before = self.stamps()?;
        self.unchanged()?;
        if !self.settings.measure
            && let Some(commit) = self.git().receipt(&self.wanted.tree)?
        {
            // The receipt covers the tree, not the commits on the way to it.
            self.of_the_commit(self.steps(&self.secret_scans()?), &before)?;
            return Ok(format!("the receipt of {commit} covers this tree"));
        }
        let started = self.host.now();
        self.of_the_commit(self.all_checks(), &before)?;
        // The run asks for it only every few seconds.
        if self.cancelled() {
            return Err(Stop::Failed("cancelled after its last check".to_owned()));
        }
        let seconds = self.host.now().saturating_sub(started);
        write_whole(
            &self.queue.root.join("last-run-seconds"),
            &seconds.to_string(),
        )?;
        let commit = self.git().publish(&self.wanted)?;
        Ok(format!(
            "in {} s, with a receipt at {commit}",
            self.host.now().saturating_sub(began)
        ))
    }

    fn unchanged(&self) -> Result<(), Stop> {
        let now = self.git().checkout()?;
        if now == self.wanted {
            return Ok(());
        }
        Err(Stop::Failed(format!(
            "the checkout moved from {} to {} meanwhile",
            self.wanted.commit, now.commit
        )))
    }

    /// Which file each name of the checkout stands for, and when it was last
    /// changed or renamed, with the directories of these files, where a new file
    /// would show. No check changes one, so another value is an edit, also one
    /// that was taken back since. The top directory is left out: builds write
    /// there.
    fn stamps(&self) -> Result<Stamps, String> {
        let mut names = BTreeSet::new();
        for file in self.git().files()? {
            let parents = Path::new(&file).ancestors().skip(1);
            names.extend(
                parents
                    .filter(|directory| !directory.as_os_str().is_empty())
                    .map(Path::to_owned),
            );
            names.insert(PathBuf::from(file));
        }
        Ok(names
            .into_iter()
            .map(|name| {
                let found = fs::symlink_metadata(self.root.join(&name)).ok();
                let stamp = found.map(|found| (found.ino(), found.ctime(), found.ctime_nsec()));
                (name, stamp)
            })
            .collect())
    }

    /// How the checkout was edited since `before`, if it was.
    fn edited(&self, before: &Stamps) -> Result<Option<String>, String> {
        let changes = self.git().changes()?;
        if !changes.is_empty() {
            return Ok(Some(format!("it has changes now:\n{changes}")));
        }
        let now = self.git().at()?;
        if now != self.wanted {
            return Ok(Some(format!("it is at {} now", now.commit)));
        }
        let now = self.stamps()?;
        let other = now
            .iter()
            .find(|(name, stamp)| before.get(*name) != Some(stamp));
        Ok(other.map(|(name, _)| format!("{} was changed", name.display())))
    }

    /// What the checks `found`, unless the checkout was edited since `before`:
    /// then they read something else than the commit, and neither a pass nor a
    /// failure is the commit's.
    fn of_the_commit(&self, found: Result<(), Stop>, before: &Stamps) -> Result<(), Stop> {
        if matches!(found, Err(Stop::Machine(_))) || self.cancelled() {
            return found;
        }
        let why = match self.edited(before) {
            Ok(None) => return found,
            Ok(Some(why)) => why,
            Err(why) if found.is_err() => {
                self.progress(&format!(
                    "whether the checkout was edited is not known: {why}"
                ));
                return found;
            }
            Err(why) => return Err(Stop::Failed(why)),
        };
        // What failed besides stays for who waits here.
        match fs::remove_file(self.request.path(FAILED_CHECK)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(Stop::Failed(format!("{FAILED_CHECK}: {error}")));
            }
            _ => {}
        }
        let also = match found {
            Err(Stop::Failed(what) | Stop::Broken(what)) => {
                format!("\nThe checks ended with this, which may come from the edit: {what}")
            }
            _ => String::new(),
        };
        Err(Stop::Failed(format!(
            "the checkout was edited during the validation, so nothing is known of {}. Leave it alone until `make validate-wait` has answered, and run `make validate` again: {why}{also}",
            self.wanted.commit
        )))
    }

    /// Wait until every earlier request has ended, and stop what dead ones left.
    fn wait_for_turn(&self, paused: &mut u64) -> Result<(), Stop> {
        self.progress("waiting for its turn");
        loop {
            if let Some(status) = self.request.status() {
                return Err(ended_by_another(&status));
            }
            if self.cancelled() {
                return Err(Stop::Failed("cancelled before it began".to_owned()));
            }
            let (mine, dead) = self.queue.turn(&self.request)?;
            for request in dead {
                self.progress(&format!(
                    "stopping what {} left",
                    request.directory.display()
                ));
                children::stop(self.host, &request.directory)?;
            }
            if mine {
                break;
            }
            self.sign_of_life("still waiting for its turn");
            self.host.sleep(Duration::from_secs(2));
        }
        if let Some(why) = hold(self.host, self.queue, self.settings.memory_limit_kib)? {
            self.pause(&why, paused)?;
        }
        Ok(())
    }

    /// Wait for the memory to fall: 45 minutes at most over the whole request,
    /// and never so long that the run after it would miss the nearest deadline.
    /// `paused` is what the request has waited so far, in seconds.
    fn pause(&self, why: &str, paused: &mut u64) -> Result<(), Stop> {
        let expected = fs::read_to_string(self.queue.root.join("last-run-seconds"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(EXPECTED_RUN_S);
        self.progress("paused until the memory has fallen");
        let (before, began) = (*paused, self.host.now());
        loop {
            let fallen = hold(self.host, self.queue, self.settings.memory_limit_kib)?.is_none();
            // The sleep and the look can both take longer than they should.
            let now = self.host.now();
            *paused = before + now.saturating_sub(began);
            if fallen && *paused <= MACHINE_WAIT_S {
                return Ok(());
            }
            let left = MACHINE_WAIT_S
                .saturating_sub(*paused)
                .min(self.deadline().saturating_sub(now + expected));
            if left == 0 {
                return Err(self.give_up(why)?);
            }
            self.sign_of_life("still paused");
            self.host.sleep(Duration::from_secs(left.min(30)));
        }
    }

    /// The nearest deadline of those who asked for this request.
    fn deadline(&self) -> u64 {
        fs::read_dir(self.request.path("deadlines"))
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                fs::read_to_string(entry.ok()?.path())
                    .ok()?
                    .trim()
                    .parse()
                    .ok()
            })
            .min()
            .unwrap_or_else(|| self.host.now() + DEADLINE_S)
    }

    /// End this and every waiting request as a problem of the machine.
    fn give_up(&self, why: &str) -> Result<Stop, String> {
        let _lock = self.queue.lock()?;
        for other in self.queue.requests()? {
            if other != self.request && other.status().is_none() && other.is_alive()? {
                other.end(&format!(
                    "MACHINE reported by {}\n",
                    self.request.directory.display()
                ))?;
            }
        }
        Ok(Stop::Machine(format!(
            "{why}. The code was not judged and there is no receipt. Restart the Mac: this memory was not seen to fall by itself. Until it has fallen no automatic request is accepted"
        )))
    }

    fn secret_scans(&self) -> Result<Vec<Step>, String> {
        let places = Places {
            root: &self.root,
            request: &self.request.directory,
        };
        Ok(checks::secret_scans(&places, &self.git().base()?))
    }

    fn all_checks(&self) -> Result<(), Stop> {
        let places = Places {
            root: &self.root,
            request: &self.request.directory,
        };
        self.steps(&checks::all(&places, &self.git().base()?))
    }

    fn steps(&self, steps: &[Step]) -> Result<(), Stop> {
        let steps: Result<Vec<Step>, String> = steps.iter().map(closed).collect();
        let run = Run {
            host: self.host,
            directory: &self.request.directory,
            logs: self.request.path("logs"),
            memory_limit_kib: self.settings.memory_limit_kib,
            say: &|line| self.progress(line),
            // Each is kept from the logins, as any other step.
            programs: &|list| {
                Suite {
                    root: &self.root,
                    built: &self.request.path(BUILT),
                    threads: self.settings.threads,
                }
                .programs(list)?
                .iter()
                .map(|program| closed(program).map_err(Unlisted::from))
                .collect()
            },
            threads: self.settings.threads,
            goes_on: &|running| {
                self.sign_of_life(&format!("still running: {running}"));
                !self.cancelled()
            },
        };
        let Report {
            failures,
            end,
            left,
        } = run.all(&steps.map_err(Stop::Broken)?);
        let stop = match end {
            None => None,
            // The cancel can come while the programs are stopped. Then nobody
            // waits for the memory, and no other request ends by it.
            Some(End::Memory { during, .. }) if self.cancelled() => {
                Some(Stop::Failed(format!("cancelled during {during}")))
            }
            Some(End::Memory { megabytes, during }) => Some(Stop::Machine(format!(
                "fseventsd grew to {megabytes} MB during {during}"
            ))),
            Some(End::Cancelled { during }) => {
                Some(Stop::Failed(format!("cancelled during {during}")))
            }
            // A program that can't be started or looked after says nothing
            // of the code.
            Some(End::Trouble(why)) => Some(Stop::Broken(why)),
        };
        if failures.is_empty() && left.is_none() {
            return stop.map_or(Ok(()), Err);
        }
        match stop {
            // The next run has to wait for the memory all the same.
            Some(Stop::Machine(why)) => {
                self.progress(&why);
                if let Err(why) = write_whole(&self.queue.root.join(HOLD), &why) {
                    // It hides nothing of what follows.
                    self.progress(&why);
                }
            }
            Some(Stop::Failed(why) | Stop::Broken(why)) => self.progress(&why),
            None => {}
        }
        if failures.is_empty() {
            // Another attempt would run beside what is left of this one.
            return Err(Stop::Failed(left.unwrap_or_default()));
        }
        if let Some(why) = left {
            self.progress(&why);
        }
        Err(self.failed(&failures)?)
    }

    /// Judge the failures of a run by the first that is one of the code. It
    /// names the check: it is the same one whenever the same code fails.
    fn failed(&self, failures: &[Failure]) -> Result<Stop, String> {
        let of_the_code = |failure: &&Failure| {
            !checks::FETCHES.contains(&failure.step.as_str()) && is_its_own(failure.code)
        };
        let found = failures.iter().find(of_the_code);
        let first = found.or_else(|| failures.first());
        let first = first.ok_or("a failure without a failed step")?;
        let tell = |one: &Failure| {
            let log = one.log.display();
            format!("{} failed, see {log}\n{}", one.step, last_lines(&one.log))
        };
        let others: Vec<String> = failures
            .iter()
            .filter(|one| *one != first)
            .map(|one| {
                let kind = if of_the_code(&one) {
                    ""
                } else {
                    "not judged: "
                };
                format!("{kind}{}", tell(one))
            })
            .collect();
        if found.is_some() {
            write_whole(&self.request.path(FAILED_CHECK), &first.step)?;
        }
        if !others.is_empty()
            && let Err(why) = write_whole(&self.request.path(FAILED_TOO), &others.join("\n"))
        {
            // It hides nothing of the first.
            self.progress(&why);
        }
        Ok(if found.is_some() {
            Stop::Failed(tell(first))
        } else {
            Stop::Broken(tell(first))
        })
    }

    /// Add a line to the request's `progress`, and a new file to each directory
    /// that an asker named, since a new file there moves a step owner's deadline.
    fn progress(&self, line: &str) {
        let now = self.host.now();
        let number = self.signs.get().0 + 1;
        self.signs.set((number, now));
        // Progress is telling, not checking: a full disk shows in the checks.
        let _ = append(&self.request.path("progress"), &format!("{now} {line}"));
        for entry in fs::read_dir(self.request.path("keep"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(directory) = fs::read_to_string(entry.path()) {
                let name = self.request.directory.file_name().unwrap_or_default();
                let name: String = name.to_string_lossy().chars().take(20).collect();
                let name = format!("validate-{name}-{number:03}.txt");
                let _ = fs::write(Path::new(directory.trim()).join(name), format!("{line}\n"));
            }
        }
    }

    fn sign_of_life(&self, line: &str) {
        if self.host.now() >= self.signs.get().1 + SIGN_OF_LIFE_S {
            self.progress(line);
        }
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")
}

fn ended_by_another(status: &str) -> Stop {
    Stop::Machine(status.trim_start_matches("MACHINE").trim().to_owned())
}

/// The end of a failed check's log, whole lines only.
pub fn last_lines(log: &Path) -> String {
    const LINES: usize = 200;
    let bytes = fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let left_out = lines.len().saturating_sub(LINES);
    let mut shown = lines[left_out..].join("\n");
    if left_out > 0 {
        shown = format!("[{left_out} earlier lines are only in the log]\n{shown}");
    }
    shown
}

#[cfg(test)]
#[expect(
    clippy::significant_drop_tightening,
    reason = "a test keeps its Home, and so the lock in it, to its end"
)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home};
    use crate::pins::{MEMORY_LIMIT_KIB, TEST_THREADS};
    use std::cell::RefCell;
    use std::fs::File;
    use std::rc::Rc;

    const COMMIT: &str = "1111111111111111111111111111111111111111";
    const TREE: &str = "2222222222222222222222222222222222222222";

    struct Scene {
        _home: Home,
        root: PathBuf,
        queue: Queue,
        request: Request,
        _alive: File,
        host: FakeHost,
    }

    /// A clean checkout at `COMMIT`, on a remote that keeps what is pushed.
    fn scene(has_receipt: bool, failing: &'static str) -> Scene {
        scene_with(has_receipt, failing, Some(1))
    }

    /// The same, with how the failing program ends.
    fn scene_with(has_receipt: bool, failing: &'static str, code: Option<i32>) -> Scene {
        scene_where(has_receipt, move |line| {
            (!failing.is_empty() && line.contains(failing)).then(|| broke(code))
        })
    }

    /// The end of a program that fails so.
    fn broke(code: Option<i32>) -> (Option<i32>, String) {
        (code, "it broke".to_owned())
    }

    /// The same, where `ends` gives the end of each program that doesn't pass.
    fn scene_where(
        has_receipt: bool,
        ends: impl Fn(&str) -> Option<(Option<i32>, String)> + 'static,
    ) -> Scene {
        let home = Home::new(tempfile::tempdir().expect("home"));
        let queue = Queue::open(home.path().join("state")).expect("queue");
        let (request, alive) = queue.add("x").expect("request");
        // One test program was built, and passes.
        let built = "{\"profile\":{\"test\":true},\"executable\":\"/a-1\"}\n\
                     {\"reason\":\"build-finished\",\"success\":true}\n";
        fs::write(request.path(BUILT), built).expect("the build's messages");
        let host = FakeHost::default();
        let pushed = Cell::new(has_receipt);
        host.answers(move |line| {
            if let Some(end) = ends(line) {
                return Some(end);
            }
            if line.starts_with("git push") {
                pushed.set(true);
            }
            let text = match line {
                _ if line.contains(" --tests ") => {
                    "/a\x001\0/a-1\x001\0CARGO_PKG_NAME\0a\0".to_owned()
                }
                _ if line.contains(" /a-1 ") => "running 1 test\ntest result: ok. 1 passed; \
                     0 failed; 0 ignored; 0 measured; 0 filtered out\n"
                    .to_owned(),
                _ if line.contains("refs/heads/main") => format!("{COMMIT}\trefs/heads/main"),
                _ if line.starts_with("git ls-remote") && pushed.get() => {
                    format!("{COMMIT}\trefs/larch-validated/v1/{TREE}\n")
                }
                _ if line.ends_with("^{tree}") => TREE.to_owned(),
                _ if line.starts_with("git rev-parse") => COMMIT.to_owned(),
                _ => String::new(),
            };
            Some((Some(0), text))
        });
        let root = home.path().to_owned();
        Scene {
            _home: home,
            root,
            queue,
            request,
            _alive: alive,
            host,
        }
    }

    fn result(scene: &Scene, measure: bool) -> String {
        let worker = Worker {
            host: &scene.host,
            queue: &scene.queue,
            request: scene.request.clone(),
            root: scene.root.clone(),
            wanted: Checkout {
                commit: COMMIT.to_owned(),
                tree: TREE.to_owned(),
            },
            settings: Settings {
                threads: TEST_THREADS,
                measure,
                memory_limit_kib: MEMORY_LIMIT_KIB,
            },
            signs: Cell::new((0, 0)),
        };
        worker.work().expect("a result");
        scene.request.status().expect("a status")
    }

    #[test]
    fn a_full_pass_scans_for_secrets_before_it_pushes_the_receipt() {
        let scene = scene(false, "");
        assert!(result(&scene, false).starts_with("PASS"));
        let asked = scene.host.asked.borrow();
        let at = |part: &str| asked.iter().position(|line| line.contains(part));
        let push = at("git push").expect("a push");
        assert!(at("--remerge-diff").expect("a scan") < push);
        assert!(at("llvm-cov report").expect("a coverage report") < push);
        assert!(at("validate-linters").expect("linters") < at("clippy").expect("clippy"));
    }

    #[test]
    fn a_receipt_is_used_again_only_after_a_scan_and_never_by_a_measurement() {
        let reused = scene(true, "");
        assert!(result(&reused, false).contains("covers this tree"));
        assert!(reused.host.was_asked("--remerge-diff"));
        assert!(!reused.host.was_asked("cargo"));

        let leaking = scene(true, "--remerge-diff");
        assert!(result(&leaking, false).starts_with("FAIL secrets failed"));

        let measured = scene(true, "");
        assert!(result(&measured, true).starts_with("PASS"));
        assert!(measured.host.was_asked("llvm-cov report"));
    }

    #[test]
    fn the_first_failure_is_named_and_ends_the_run_without_a_receipt() {
        let scene = scene(false, "cargo metadata --locked");
        let status = result(&scene, false);
        assert!(
            status.starts_with("FAIL dependency-settings failed"),
            "{status}"
        );
        assert!(status.contains("it broke"), "{status}");
        assert!(!scene.host.was_asked("rust-clippy"));
        assert!(!scene.host.was_asked("git push"));
    }

    /// A compile error fails Clippy and the build, in any order. The worker for
    /// pull requests confirms a failure only if the same step fails again.
    #[test]
    fn whatever_fails_first_the_first_step_of_the_list_is_named() {
        for (clippy_s, build_s) in [(9, 3), (3, 9), (5, 5)] {
            let scene = scene_where(false, |line| {
                let fails = line.contains("rust-clippy") || line.contains("--no-run");
                fails.then(|| broke(Some(1)))
            });
            scene
                .host
                .lasting
                .replace(vec![("rust-clippy", clippy_s), ("--no-run", build_s)]);
            let status = result(&scene, false);
            assert!(status.starts_with("FAIL clippy failed"), "{status}");
            assert!(!status.contains("build"), "{status}");
            let others = fs::read_to_string(scene.request.path(FAILED_TOO));
            let others = others.unwrap_or_default();
            assert_eq!(
                others.starts_with("build failed, see "),
                build_s <= clippy_s
            );
            let check = fs::read_to_string(scene.request.path(FAILED_CHECK));
            assert_eq!(check.expect("a failed check"), "clippy");
            let progress = fs::read_to_string(scene.request.path("progress")).expect("progress");
            assert_eq!(
                progress.contains("stopped build, since clippy failed"),
                build_s > clippy_s
            );
            assert!(!scene.host.was_asked("--tests"));
        }
    }

    #[test]
    fn a_program_that_cannot_be_started_is_a_problem_of_the_machine() {
        let scene = scene(false, "");
        scene.host.unstartable.set(Some("a/a-1"));
        let status = result(&scene, false);
        assert!(
            status.starts_with("MACHINE a/a-1 can't start\n"),
            "{status}"
        );
        assert!(!scene.request.path(FAILED_CHECK).exists());
        assert!(!scene.host.was_asked("git push"));
    }

    /// The step keeps its name, whichever program fails, since a failure counts
    /// once the same step failed twice. A program that a signal ended, or that
    /// can't start, tells nothing of the code.
    #[test]
    fn a_failed_test_program_is_judged_by_how_it_ended() {
        for (code, of_the_code) in [(Some(101), true), (Some(127), false), (None, false)] {
            let scene = scene_with(false, " /a-1 ", code);
            let status = result(&scene, false);
            assert!(status.contains("a/a-1 failed after 0 s"), "{status}");
            let check = fs::read_to_string(scene.request.path(FAILED_CHECK));
            let named = of_the_code.then(|| checks::TESTS.to_owned());
            assert_eq!(check.ok(), named);
            assert!(!scene.host.was_asked("git push"));
        }
    }

    #[test]
    fn a_finding_beside_a_failed_fetch_is_a_failure_of_the_code() {
        let scene = scene_where(false, |line| {
            let fails = line.contains("cargo fetch") || line.contains("validate-linters");
            fails.then(|| broke(Some(1)))
        });
        scene.host.lasting.replace(vec![("validate-linters", 9)]);
        let status = result(&scene, false);
        assert!(status.starts_with("FAIL linters failed"), "{status}");
        let others = fs::read_to_string(scene.request.path(FAILED_TOO)).expect("the other");
        assert!(
            others.starts_with("not judged: crates failed, see "),
            "{others}"
        );
    }

    #[test]
    fn a_failure_does_not_hide_that_the_memory_grew_nor_the_other_way_round() {
        for in_the_way in [false, true] {
            let scene = scene(false, "--no-run");
            scene.host.lasting.replace(vec![("rust-clippy", 90)]);
            scene.host.grows_at.set(Some((20, MEMORY_LIMIT_KIB + 1)));
            let path = scene.queue.root.join(HOLD);
            if in_the_way {
                fs::create_dir(&path).expect("a directory");
            }
            let status = result(&scene, false);
            assert!(status.starts_with("FAIL build failed"), "{status}");
            let check = fs::read_to_string(scene.request.path(FAILED_CHECK));
            assert_eq!(check.expect("a failed check"), "build");
            assert_eq!(path.is_file(), !in_the_way);
        }
    }

    /// Another attempt would run beside what the first one left.
    #[test]
    fn a_program_that_does_not_end_is_followed_by_no_other_attempt() {
        let scene = scene(false, "");
        scene.host.lasting.replace(vec![("rust-clippy", 90)]);
        scene.host.grows_at.set(Some((20, MEMORY_LIMIT_KIB + 1)));
        scene.host.immortal.set(true);
        let status = result(&scene, false);
        assert!(status.starts_with("FAIL "), "{status}");
        assert!(status.contains("still run"), "{status}");
        assert!(scene.queue.root.join(HOLD).exists());
        assert!(scene.request.path("children").exists());
        let asked = scene.host.asked.borrow();
        let scans = asked.iter().filter(|line| line.contains("--remerge-diff"));
        assert_eq!(scans.count(), 1);
    }

    /// Edit the clone at `root` in the way `edit`.
    fn edit_clone(root: &Path, edit: &str) {
        let file = root.join("src/b.rs");
        let aside = root.join("aside");
        match edit {
            "a swap" => {
                fs::rename(&file, &aside).expect("aside");
                fs::write(&file, "other").expect("another");
                fs::rename(&aside, &file).expect("back");
            }
            "a file for a while" => {
                fs::write(root.join("src/c.rs"), "").expect("a file");
                fs::remove_file(root.join("src/c.rs")).expect("gone");
            }
            "a build" => fs::write(root.join("built"), "").expect("no edit"),
            "none" => {}
            _ => {
                fs::write(&file, "other").expect("an edit");
                fs::write(&file, "").expect("taken back");
            }
        }
    }

    /// The clone is edited while a check runs, or while the secrets are looked for
    /// beside a receipt. Whatever is then found is not the commit's.
    #[test]
    fn a_checkout_edited_during_the_checks_has_neither_a_pass_nor_a_failed_check() {
        let edits = [
            "stays",
            "is committed",
            "is taken back",
            "a swap",
            "a file for a while",
            "a build",
            "none",
        ];
        for (edit, fails, receipt) in edits.iter().flat_map(|edit| {
            [(false, false), (true, false), (false, true), (true, true)]
                .map(|(fails, receipt)| (*edit, fails, receipt))
        }) {
            let root = Rc::new(RefCell::new(PathBuf::new()));
            let (place, edited) = (Rc::clone(&root), Cell::new(false));
            let during = if receipt {
                "--remerge-diff"
            } else {
                "rust-clippy"
            };
            let scene = scene_where(receipt, move |line| {
                if line.contains(during) {
                    edit_clone(&place.borrow(), edit);
                    edited.set(true);
                    return fails.then(|| broke(Some(1)));
                }
                let is = |what| edited.get() && edit == what;
                let answer = match line {
                    _ if line.starts_with("git ls-files") => "src/a.rs\0src/b.rs\0".to_owned(),
                    _ if line.starts_with("git status") && is("stays") => " M src/b.rs".to_owned(),
                    _ if line.ends_with("HEAD^{commit}") && is("is committed") => {
                        COMMIT.replace('1', "3")
                    }
                    _ => return None,
                };
                Some((Some(0), answer))
            });
            fs::create_dir(scene.root.join("src")).expect("src");
            for name in ["src/a.rs", "src/b.rs"] {
                fs::write(scene.root.join(name), "").expect("file");
            }
            root.replace(scene.root.clone());
            let status = result(&scene, false);
            let case = format!("{edit}, {fails}, {receipt}: {status}");
            let same = ["a build", "none"].contains(&edit);
            let told = "FAIL the checkout was edited during the validation";
            assert_eq!(status.starts_with(told), !same, "{case}");
            assert_eq!(status.starts_with("PASS"), same && !fails, "{case}");
            assert_eq!(status.contains(" failed, see "), fails, "{case}");
            let check = scene.request.path(FAILED_CHECK).exists();
            assert_eq!(check, same && fails, "{case}");
            let pushed = scene.host.was_asked("git push");
            assert_eq!(pushed, same && !fails && !receipt, "{case}");
        }
    }

    /// Both failures of an edited checkout are told to who waits, and a git that
    /// can't be asked is no edit.
    #[test]
    fn what_the_checks_of_an_edited_checkout_found_is_not_lost() {
        for edit in [true, false] {
            let failed = Cell::new(false);
            let scene = scene_where(false, move |line| {
                if line.contains("rust-clippy") || line.contains("--no-run") {
                    failed.set(true);
                    return Some(broke(Some(1)));
                }
                let asked = failed.get() && line.starts_with("git status");
                asked.then(|| {
                    if edit {
                        (Some(0), " M b.rs".to_owned())
                    } else {
                        (Some(128), "fatal: an index".to_owned())
                    }
                })
            });
            let lasting = vec![("rust-clippy", 5), ("--no-run", 5)];
            scene.host.lasting.replace(lasting);
            let status = result(&scene, false);
            assert!(status.contains("clippy failed, see "), "{status}");
            assert_eq!(status.contains("was edited"), edit, "{status}");
            assert_eq!(scene.request.path(FAILED_CHECK).exists(), !edit);
            let others = fs::read_to_string(scene.request.path(FAILED_TOO)).expect("the other");
            assert!(others.contains("build failed"), "{others}");
        }
    }

    #[test]
    fn a_cancelled_request_ends_no_other_for_the_memory() {
        // With the growth, and while the programs are stopped for it.
        for at in [20, 21] {
            let scene = scene(false, "");
            let (waiting, _alive) = scene.queue.add("y").expect("another request");
            scene.host.lasting.replace(vec![("rust-clippy", 90)]);
            scene.host.grows_at.set(Some((20, MEMORY_LIMIT_KIB + 1)));
            let cancel = scene.request.path(CANCEL);
            scene.host.appears.replace(Some((at, cancel)));
            let status = result(&scene, false);
            assert!(status.starts_with("FAIL cancelled during"), "{status}");
            assert_eq!(waiting.status(), None);
        }
    }

    #[test]
    fn a_report_that_cannot_be_written_hides_no_finding() {
        let scene = scene_where(false, |line| {
            let fails = line.contains("cargo fetch") || line.contains("validate-linters");
            fails.then(|| broke(Some(1)))
        });
        scene.host.lasting.replace(vec![("validate-linters", 9)]);
        fs::create_dir(scene.request.path(FAILED_TOO)).expect("in the way");
        let status = result(&scene, false);
        assert!(status.starts_with("FAIL linters failed"), "{status}");
        assert!(scene.request.path(FAILED_CHECK).exists());
    }

    #[test]
    fn a_cancel_after_the_last_look_leaves_no_receipt() {
        let scene = scene(false, "");
        scene.host.lasting.replace(vec![("--clean", 2)]);
        let cancel = scene.request.path(CANCEL);
        scene.host.appears.replace(Some((2, cancel)));
        let status = result(&scene, false);
        let mut lines = status.lines();
        assert_eq!(lines.next(), Some("FAIL cancelled after its last check"));
        assert!(lines.all(|line| line.starts_with("fseventsd of this Mac: ")));
        assert!(!scene.host.was_asked("git push"));
    }

    #[test]
    fn a_cancelled_run_stops_all_that_runs() {
        let scene = scene(false, "");
        let cancel = scene.request.path(CANCEL);
        let both = vec![("rust-clippy", 90), ("--no-run", 90)];
        scene.host.lasting.replace(both);
        scene.host.appears.replace(Some((20, cancel)));
        let status = result(&scene, false);
        assert!(status.starts_with("FAIL cancelled during clippy, build\nfseventsd of this Mac: "));
        assert_eq!(scene.host.signalled().len(), 2);
        assert!(!scene.request.path("children").exists());
    }

    #[test]
    fn only_an_exit_code_of_the_check_itself_is_a_failure_of_the_code() {
        for (failing, code, of_the_code) in [
            ("rust-clippy", Some(1), true),
            ("rust-clippy", Some(101), true),
            ("rust-clippy", None, false),
            ("rust-clippy", Some(126), false),
            ("rust-clippy", Some(127), false),
            ("rust-clippy", Some(137), false),
            ("cargo fetch", Some(101), false),
            ("--all-features fetch", Some(1), false),
            // A lock file that is out of date, and a `deny.toml` with a mistake.
            ("cargo metadata --locked --offline", Some(101), true),
            ("check sources", Some(1), true),
        ] {
            let scene = scene_with(false, failing, code);
            let (waiting, _alive) = scene.queue.add("y").expect("another request");
            let status = result(&scene, false);
            let word = if of_the_code { "FAIL " } else { "MACHINE " };
            assert!(status.starts_with(word), "{failing} {code:?}: {status}");
            assert!(status.contains("it broke"), "{status}");
            assert_eq!(scene.request.path(FAILED_CHECK).exists(), of_the_code);
            assert_eq!(waiting.status(), None, "no other request ends by it");
            assert!(!scene.queue.root.join(HOLD).exists());
        }
    }

    #[test]
    fn a_named_pull_request_gets_its_check_for_a_pass_alone() {
        for (failing, started) in [("", true), ("rust-clippy", false)] {
            let scene = scene(false, failing);
            fs::write(scene.request.path("prs/7"), "1").expect("a pull request");
            result(&scene, false);
            assert_eq!(scene.host.was_asked("gh workflow run"), started);
            let progress = fs::read_to_string(scene.request.path("progress")).expect("progress");
            assert_eq!(progress.contains("confirms a failure first"), !started);
        }
    }

    #[test]
    fn grown_memory_ends_every_waiting_request_as_a_machine_problem() {
        let scene = scene(false, "");
        let (waiting, _alive) = scene.queue.add("y").expect("another request");
        scene.host.memory.replace(vec![MEMORY_LIMIT_KIB + 1]);
        assert!(result(&scene, false).starts_with("MACHINE fseventsd grew"));
        assert!(waiting.status().expect("ended too").starts_with("MACHINE"));
        assert!(!scene.host.was_asked("git push"));
        assert_eq!(scene.host.clock.get(), MACHINE_WAIT_S);
        assert!(
            hold(&scene.host, &scene.queue, MEMORY_LIMIT_KIB)
                .expect("hold")
                .is_some()
        );
        scene.host.memory.replace(vec![1]);
        assert_eq!(hold(&scene.host, &scene.queue, MEMORY_LIMIT_KIB), Ok(None));
    }

    #[test]
    fn a_memory_stop_while_a_receipt_is_reused_protects_the_machine_too() {
        let grown = scene(true, "");
        let (waiting, _alive) = grown.queue.add("y").expect("another request");
        grown.host.memory.replace(vec![MEMORY_LIMIT_KIB + 1]);
        let status = result(&grown, false);
        assert!(status.starts_with("MACHINE fseventsd grew"), "{status}");
        assert!(status.contains("during secrets"), "{status}");
        assert!(waiting.status().expect("ended too").starts_with("MACHINE"));
        assert!(grown.queue.root.join(HOLD).exists());

        let fallen = scene(true, "");
        fallen
            .host
            .memory
            .replace(vec![MEMORY_LIMIT_KIB + 1, MEMORY_LIMIT_KIB + 1, 1]);
        assert!(result(&fallen, false).contains("covers this tree"));
    }

    #[test]
    fn a_receipt_is_looked_for_only_in_turn() {
        let mut later = scene(true, "");
        let (request, _alive) = later.queue.add("y").expect("a later request");
        // The first request goes on, so only this end lets the second one out.
        request.end("MACHINE reported by the first\n").expect("end");
        later.request = request;
        assert!(result(&later, false).starts_with("MACHINE"));
        assert!(!later.host.was_asked("git ls-remote"));
    }

    #[test]
    fn a_hold_before_the_turn_counts_toward_the_wait_for_memory() {
        let scene = scene(false, "");
        fs::write(scene.queue.root.join(HOLD), "fseventsd grew").expect("hold");
        // Half an hour of the hold, a look that ends it, and a new growth.
        let mut memory = vec![MEMORY_LIMIT_KIB + 1; 60];
        memory.extend([1, MEMORY_LIMIT_KIB + 1]);
        scene.host.memory.replace(memory);
        assert!(result(&scene, false).starts_with("MACHINE fseventsd grew"));
        assert!(scene.host.was_asked("--remerge-diff"));
        assert_eq!(scene.host.clock.get(), MACHINE_WAIT_S);
    }

    #[test]
    fn a_recovery_after_the_whole_wait_comes_too_late() {
        // Each sleep ends a second late, so the first pause ends after 87 of
        // them and leaves 3 s. The second sleeps these and ends a second late.
        let grown = MEMORY_LIMIT_KIB + 1;
        let mut memory = vec![grown; 88];
        // The look that ends the first pause, and four from the growth in the
        // first check to the first look of the second pause.
        memory.extend([1, grown, grown, grown, grown, 1]);
        for (late, ended) in [(1, "MACHINE fseventsd grew"), (0, "PASS")] {
            let scene = scene(false, "");
            fs::write(scene.queue.root.join(HOLD), "fseventsd grew").expect("hold");
            scene.host.late.set(late);
            scene.host.memory.replace(memory.clone());
            let status = result(&scene, false);
            assert!(status.starts_with(ended), "{status}");
            let waited = scene.host.clock.get();
            assert_eq!(
                waited,
                if late == 1 {
                    MACHINE_WAIT_S + 1
                } else {
                    88 * 30
                }
            );
        }
    }

    /// The count alone neither fails nor holds up a validation.
    #[test]
    fn a_high_count_of_switches_is_told_and_changes_nothing() {
        let scene = scene(false, "");
        let count = Cell::new(fsevents::RESTART_SWITCHES);
        let answer = scene.host.take_answer();
        scene.host.answers(move |line| {
            if !line.starts_with("top ") {
                return answer(line);
            }
            count.set(count.get() + 7);
            Some((Some(0), format!("5 {} 17M fseventsd\n", count.get())))
        });
        let status = result(&scene, false);
        assert!(status.starts_with("PASS"), "{status}");
        assert_eq!(scene.host.clock.get(), 0, "it waited");
        let told = status.lines().last().expect("a line");
        let wanted = "80000014 context switches (7 during this run). Restart the Mac";
        assert!(told.contains(wanted), "{told}");
        let progress = fs::read_to_string(scene.request.path("progress")).expect("progress");
        assert!(progress.contains("80000007 context switches. Restart the Mac"));
        assert!(progress.contains(told), "{progress}");
        let history =
            fs::read_to_string(scene.queue.root.join(fsevents::HISTORY)).expect("a history");
        assert_eq!(history, format!("0 000000000001-x {told}\n"));
    }

    #[test]
    fn a_stuck_look_is_not_tried_again_and_ends_no_validation() {
        let scene = scene(false, "");
        scene.host.hanging.set(Some("top -l"));
        let status = result(&scene, false);
        assert!(status.starts_with("PASS"), "{status}");
        assert!(status.contains("fseventsd of this Mac: not read: `top -l`"));
        let asked = scene.host.asked.borrow();
        assert_eq!(
            asked.iter().filter(|line| line.starts_with("top")).count(),
            1
        );
    }

    /// Such a request did no check, so there is nothing to tell of it.
    #[test]
    fn a_request_that_never_gets_its_turn_looks_at_nothing() {
        let scene = scene(false, "");
        fs::write(scene.request.path(CANCEL), "").expect("a cancel");
        assert_eq!(result(&scene, false), "FAIL cancelled before it began\n");
        assert!(!scene.host.was_asked("top"));
        assert!(!scene.queue.root.join(fsevents::HISTORY).exists());
    }

    #[test]
    fn a_near_deadline_shortens_the_wait_for_memory() {
        let scene = scene(false, "");
        fs::write(scene.request.path("deadlines/1"), "1500").expect("deadline");
        scene.host.memory.replace(vec![MEMORY_LIMIT_KIB + 1]);
        assert!(result(&scene, false).starts_with("MACHINE"));
        assert!(scene.host.clock.get() <= 600, "{}", scene.host.clock.get());
    }

    #[test]
    fn a_run_starts_again_once_the_memory_has_fallen() {
        let scene = scene(false, "");
        scene
            .host
            .memory
            .replace(vec![MEMORY_LIMIT_KIB + 1, MEMORY_LIMIT_KIB + 1, 1]);
        assert!(result(&scene, false).starts_with("PASS"));
    }
}
