//! The worker that validates the heads of open pull requests with nobody
//! there, and the supervisor that starts it again when it dies.
//!
//! `~/.cache/larch-validate/watch/` holds both:
//!
//! - `supervisor` and `worker`: locks, each held by its process for its life.
//! - `larch-validate`: the supervisor's program, a copy that no clone can lose.
//! - `main/`: a checkout of `main`, from which the worker is built and run.
//! - `heads/`: the checkout in which heads are validated, with its build output.
//! - `events.tsv`: `<time> <head> <event>` lines, so counts and places survive a
//!   restart.
//! - `<head>.failed`: the last failure of a head's code, as its validation told it.
//! - `<head>.failure`: why a head failed twice, as it may be published.
//! - `<head>.end`: what its pull request is told when nothing more is tried.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::ASKED;
use crate::covered::{Answer, by_receipt, covered};
use crate::fsevents;
use crate::git::{Git, is_id};
use crate::host::{Host, Machine, Step, withhold_credentials};
use crate::pins::{DEADLINE_S, VALIDATION};
use crate::publish;
use crate::queue::{Queue, Request, try_lock, write_whole};
use crate::report::{self, gh};
use crate::worker::{CANCEL, FAILED_CHECK};

const PAUSE: Duration = Duration::from_secs(30);
/// How often each thing is tried for a head.
const TRIES: usize = 3;
/// A code failure counts once it came twice: some tests have time limits that
/// a loaded Mac can miss.
const CONFIRMED: usize = 2;
/// How long a started check may take before it is started again.
const CHECK_S: u64 = 300;
/// How `start --automatic` says that the memory guard holds.
const HELD: &str = "FAIL MACHINE ";
/// A driver without this file has no sandbox and doesn't name a failed check.
const DRIVER: &str = "crates/larch-validate/src/watch.rs";
/// Set to `0`, nothing starts the supervisor.
const SWITCH: &str = "LARCH_VALIDATE_WATCH";

/// Begins the event of a failure of the code, before the name of the step.
const FAILED_STEP: &str = "failed ";
/// The event of a head that was first found without a receipt.
const SEEN: &str = "seen";
const MAIN: &str = "+refs/heads/main:refs/remotes/origin/main";

fn home(queue: &Queue) -> PathBuf {
    queue.root.join("watch")
}

/// Start the supervisor unless one runs. It holds its lock as standard input.
pub fn ensure(queue: &Queue, url: &str) -> Result<(), String> {
    if std::env::var_os(SWITCH).is_some_and(|value| value == "0") {
        return Ok(());
    }
    let home = home(queue);
    fs::create_dir_all(&home).map_err(|error| error.to_string())?;
    let Some(lock) = try_lock(&home.join("supervisor"))? else {
        return Ok(());
    };
    let program = home.join("larch-validate");
    let new = home.join(format!("larch-validate.{}", std::process::id()));
    let log = File::create(home.join("supervisor.log")).map_err(|error| error.to_string())?;
    std::env::current_exe()
        .and_then(|myself| fs::copy(myself, &new))
        .and_then(|_| fs::rename(&new, &program))
        .map_err(|error| error.to_string())?;
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok the supervisor outlives its parent, in a crate without dependencies
    command
        .args(["supervise", url])
        .current_dir(&home)
        .stdin(Stdio::from(lock))
        .stderr(log.try_clone().map_err(|error| error.to_string())?)
        .stdout(log)
        .process_group(0);
    withhold_credentials(&mut command, true);
    command.spawn().map_err(|error| error.to_string())?;
    println!("started the worker that validates open pull requests, see docs/validate.md");
    Ok(())
}

/// Build and run the worker of `main`, again whenever it ends.
pub fn supervise(host: &Machine, queue: &Queue, url: &str) -> Result<(), String> {
    let home = home(queue);
    loop {
        let main = clone(host, &home, "main", url).and_then(|main| {
            Git::new(host, &main).switch("origin/main")?;
            Ok(main)
        });
        let ended = main.and_then(|main| {
            let argv = ["make", "--no-print-directory", "validate-watch-worker"];
            let step = Step::new("worker", &main, &argv);
            Machine::follow(&step, &home.join("worker.log"))
        });
        println!("{} the worker ended: {ended:?}", host.now());
        host.sleep(PAUSE);
    }
}

fn clone(host: &dyn Host, home: &Path, name: &str, url: &str) -> Result<PathBuf, String> {
    let root = home.join(name);
    let git = Git::new(host, home);
    if !root.join(".git").exists() {
        git.clone_from(url, name)?;
    }
    let git = Git::new(host, &root);
    git.fetch(&[MAIN])?;
    Ok(root)
}

/// One open pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Open {
    number: u64,
    head: String,
    branch: String,
    draft: bool,
}

struct Watch<'a> {
    host: &'a dyn Host,
    home: PathBuf,
    heads: Git<'a>,
}

/// Look after the open pull requests until `main` has another worker.
pub fn work(host: &dyn Host, queue: &Queue, root: &Path) -> Result<(), String> {
    let home = home(queue);
    let Some(_lock) = try_lock(&home.join("worker"))? else {
        return Err("another worker runs".to_owned());
    };
    let url = Git::new(host, root).remote_url()?;
    let myself = Git::new(host, root).head()?;
    let heads = clone(host, &home, "heads", &url)?;
    let watch = Watch {
        host,
        home,
        heads: Git::new(host, &heads),
    };
    loop {
        // One failed look, such as one without a network, ends nothing.
        if let Err(why) = watch.round() {
            println!("{} {why}", host.now());
        }
        match watch.heads.differs(&myself, "origin/main", VALIDATION) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(why) => println!("{} {why}", host.now()),
        }
        host.sleep(PAUSE);
    }
}

impl Watch<'_> {
    /// Do what is due, and validate the head that waits longest. One that can't
    /// be started leaves its turn to the next.
    fn round(&self) -> Result<(), String> {
        for open in self.look(None)? {
            match self.validate(&open) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(why) => self.log(&open, &why),
            }
        }
        Ok(())
    }

    /// Do for each pull request what needs no validation, and return those that
    /// need one, the first found first. `running` is under way.
    fn look(&self, running: Option<&str>) -> Result<Vec<Open>, String> {
        self.heads.fetch(&[MAIN])?;
        let base = self.heads.commit("origin/main")?;
        let mut missing = Vec::new();
        for open in self.open()? {
            if running == Some(open.head.as_str()) {
                continue;
            }
            match self.serve(&open, &base) {
                Ok(true) => missing.push(open),
                Ok(false) => {}
                // One bad pull request holds up no other.
                Err(why) => self.log(&open, &why),
            }
        }
        let events = self.events()?;
        missing.sort_by_key(|open| {
            events
                .iter()
                .position(|event| event.head == open.head && event.name == SEEN)
        });
        Ok(missing)
    }

    fn log(&self, open: &Open, why: &str) {
        println!("{} #{}: {why}", self.host.now(), open.number);
    }

    /// The operator's own open pull requests to main, the closest to landing
    /// first: those that are ready, then the oldest.
    fn open(&self) -> Result<Vec<Open>, String> {
        let text = gh(
            &self.heads,
            &[
                "pr",
                "list",
                "--state",
                "open",
                "--base",
                "main",
                "--author",
                "@me",
                "--limit",
                "200",
                "--json",
                "number,headRefOid,headRefName,isDraft,isCrossRepository",
                "--jq",
                ".[]|select(.isCrossRepository|not)|[.isDraft,.number,.headRefOid,.headRefName]|map(tostring)|join(\"\\t\")",
            ],
        )?;
        let mut all: Vec<Open> = text.lines().filter_map(parse_open).collect();
        all.sort_by_key(|open| (open.draft, open.number));
        Ok(all)
    }

    /// Bring one pull request a step on. Says whether it needs a validation.
    fn serve(&self, open: &Open, base: &str) -> Result<bool, String> {
        let head = &open.head;
        if self.count(head, "final")? > 0 {
            return Ok(false);
        }
        if self.count(head, "end")? > 0 {
            return self.tell_the_end(open).map(|()| false);
        }
        self.heads.fetch(&[head])?;
        match covered(&self.heads, head, base)? {
            Answer::Covered(_) => self.start_check(open, base, None)?,
            Answer::Conflict => {}
            Answer::Outdated(why) => self.update(open, &why)?,
            Answer::Missing(_) => {
                if let Some(failure) = self.failure(head)? {
                    self.start_check(open, base, Some(&failure))?;
                } else if !self.heads.has(head, DRIVER)? {
                    self.end(
                        open,
                        "The branch has no `make validate`, or an older one. Merge main into it.",
                    )?;
                } else if self.count(head, "passed")? >= TRIES {
                    self.end(
                        open,
                        "The validation passed each time, but the check on main finds no receipt of it. The branch may have another `CONTRACT`.",
                    )?;
                } else {
                    if self.count(head, SEEN)? == 0 {
                        self.event(head, SEEN)?;
                    }
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Why the validation of a head failed, once that is confirmed. It follows
    /// from the recorded failures alone, so a worker that dies loses nothing.
    fn failure(&self, head: &str) -> Result<Option<String>, String> {
        let failures = self.failures(head)?;
        let times = |step: &String| failures.iter().filter(|one| *one == step).count();
        if !failures.iter().any(|step| times(step) >= CONFIRMED) {
            return Ok(None);
        }
        let reason = self.file(head, "failure");
        match fs::read_to_string(&reason) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            read => {
                return read
                    .map(Some)
                    .map_err(|error| format!("the reason of the failure: {error}"));
            }
        }
        let status = fs::read_to_string(self.file(head, "failed"))
            .map_err(|error| format!("the last failure: {error}"))?;
        let why = publish::reason(self.host, &self.home, &status);
        write_whole(&reason, &why)?;
        Ok(Some(why))
    }

    /// The step of each failure of the code of a head, the oldest first.
    fn failures(&self, head: &str) -> Result<Vec<String>, String> {
        let events = self.events()?.into_iter();
        Ok(events
            .filter(|event| event.head == head)
            .filter_map(|event| event.name.strip_prefix(FAILED_STEP).map(ToOwned::to_owned))
            .collect())
    }

    fn file(&self, head: &str, what: &str) -> PathBuf {
        self.home.join(format!("{head}.{what}"))
    }

    /// Start the check of a receipt or of a confirmed failure, and again until
    /// its answer is seen at the head: it drops a request when main has moved.
    fn start_check(&self, open: &Open, base: &str, failure: Option<&str>) -> Result<(), String> {
        let what = if failure.is_some() {
            "failure"
        } else {
            "check"
        };
        let reported = by_receipt(&self.heads, base, &open.branch)?;
        let runs = report::runs_of_ci(&self.heads, open.number, &open.head, &open.branch)?;
        // Before CI runs there is no suite in which the checks would count, and
        // nothing to compare with.
        let Some(newest) = report::newest(&runs) else {
            return Ok(());
        };
        let kind = if reported {
            let kind = format!("{what} for CI run {}", newest.id);
            let suites = report::suites_with_checks(&self.heads, &open.head, failure.is_some())?;
            if suites.contains(&newest.suite) {
                if failure.is_some() {
                    return self.event(&open.head, "final");
                }
                // `recall` can take them back. Then the tries begin anew.
                if self.last(&open.head, &kind)? > self.last(&open.head, &arrived(&kind))? {
                    self.event(&open.head, &arrived(&kind))?;
                }
                return Ok(());
            }
            if let Some(holder) = runs.iter().find(|run| suites.contains(&run.suite)) {
                return self.tell_of_another_run(open, holder.id, newest.id);
            }
            kind
        } else {
            // Each run that CI ends for the pull request gets one comparison.
            // One that is queued after the start gets its own later.
            let kind = format!(
                "{what} to record for CI run {}, attempt {}",
                newest.id, newest.attempt
            );
            // While a run goes on, its suite can still show the attempt before.
            if !newest.ended
                || self.count(&open.head, &kind)? > 0
                || report::answer_of_ci(&self.heads, &open.head, newest.suite)?.is_none()
            {
                return Ok(());
            }
            kind
        };
        let refused = format!("{kind} refused");
        let since = self.last(&open.head, &arrived(&kind))?;
        let mut tries = self.times(&open.head, &kind)?;
        tries.extend(self.times(&open.head, &refused)?);
        let tries = tries.into_iter().filter(|time| *time > since).count();
        let last = self
            .last(&open.head, &kind)?
            .max(self.last(&open.head, &refused)?);
        if tries > 0 && last + CHECK_S > self.host.now() {
            return Ok(());
        }
        if tries >= TRIES {
            return self.end(
                open,
                "The workflow `receipt-check` was started three times, but its checks did not arrive.",
            );
        }
        let started = report::start(
            &self.heads,
            open.number,
            &open.head,
            failure.unwrap_or_default(),
            Some(newest.suite),
        );
        if let Err(why) = started {
            self.event(&open.head, &refused)?;
            if tries + 1 < TRIES {
                return Err(why);
            }
            return self.end_with(
                open,
                "The workflow `receipt-check` could not be started. The last answer:",
                &why,
            );
        }
        self.event(&open.head, &kind)
    }

    /// GitHub gives reported checks to the oldest CI run of a head, and only
    /// those in the pull request's newest one count. Once a person has deleted
    /// the run that was seen to hold them, the check is started again.
    fn tell_of_another_run(&self, open: &Open, holder: u64, newest: u64) -> Result<(), String> {
        let event = format!("in CI run {holder} and not {newest}");
        if self.count(&open.head, &event)? > 0 {
            return Ok(());
        }
        self.comment(
            open,
            &format!(
                "CI ran more than once at this head. The checks that the receipt answers stand in run {holder}, but only those in run {newest}, the newest of this pull request, count. Delete the other one: `gh run delete {holder}`. Then the checks are reported again."
            ),
        )?;
        self.event(&open.head, &event)
    }

    /// Let GitHub merge main into the branch, once for a head.
    fn update(&self, open: &Open, why: &str) -> Result<(), String> {
        if self.count(&open.head, "update")? > 0 {
            return self.end(open, why);
        }
        self.event(&open.head, "update")?;
        let path = format!(
            "repos/{{owner}}/{{repo}}/pulls/{}/update-branch",
            open.number
        );
        let head = format!("expected_head_sha={}", open.head);
        gh(&self.heads, &["api", "-X", "PUT", &path, "-f", &head]).map(drop)
    }

    /// Validate a head with its own driver, tools and PATH, as its author would.
    /// Says whether a validation ran: the next look delivers what came of it.
    fn validate(&self, open: &Open) -> Result<bool, String> {
        const COMMAND: &str = "make validate";
        self.heads.switch(&open.head)?;
        if !self.install_tools(open)? {
            return Ok(false);
        }
        let asked = self.heads.root.join(ASKED);
        match fs::remove_file(&asked) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {error}", asked.display()));
            }
            _ => {}
        }
        // Whoever waits for the checks has waited since the head was found.
        let deadline = self.first(&open.head, SEEN)? + DEADLINE_S;
        let arguments = format!("ARGS=--automatic --deadline {deadline}");
        let argv = ["make", "--no-print-directory", "validate", &arguments];
        let (code, text) = self.call(&Step::new("start", &self.heads.root, &argv));
        if code != Some(0) {
            if let Some(held) = text.lines().find(|line| line.starts_with(HELD)) {
                // The guard holds the machine: no try.
                self.tell_of_machine(open, held)?;
            } else {
                self.failed_try(open, COMMAND, &text)?;
            }
            return Ok(false);
        }
        let ended = usable_request(&asked, &open.head).and_then(|request| {
            let status = self.wait_for(&request, open)?;
            Ok((request, fsevents::without_line(&status).to_owned()))
        });
        let (request, status) = match ended {
            Ok(ended) => ended,
            Err(why) => {
                let text = format!("{why}\n{text}");
                self.failed_try(open, "the request of make validate", &text)?;
                return Ok(false);
            }
        };
        if status.starts_with("PASS") {
            self.event(&open.head, "passed")?;
        } else if !request.path(CANCEL).exists() {
            self.failed_validation(open, &request, &status)?;
        }
        Ok(true)
    }

    /// Count a validation without a pass. A failure of the code is confirmed
    /// once the same step failed twice.
    fn failed_validation(
        &self,
        open: &Open,
        request: &Request,
        status: &str,
    ) -> Result<(), String> {
        let head = &open.head;
        let Ok(step) = fs::read_to_string(request.path(FAILED_CHECK)) else {
            // It counts before anything is told, since a comment can fail.
            self.event(head, "machine")?;
            if self.count(head, "machine")? >= TRIES {
                return self.end_with(
                    open,
                    "The Mac had a problem each time, so nothing more is tried at this head. The last one:",
                    status,
                );
            }
            return self.tell_of_machine(open, status);
        };
        write_whole(&self.file(head, "failed"), status)?;
        self.event(head, &format!("{FAILED_STEP}{}", step.trim()))?;
        if self.failure(head)?.is_none() && self.failures(head)?.len() >= TRIES {
            return self.end_with(
                open,
                "The validation failed three times, each time in another step, so no failure is confirmed. The last one:",
                status,
            );
        }
        Ok(())
    }

    /// A call whose own trouble, such as its time limit, is a failure like any.
    fn call(&self, step: &Step) -> (Option<i32>, String) {
        self.host.capture(step).unwrap_or_else(|why| (None, why))
    }

    /// Count a failed attempt of one kind, and end the head after the last.
    fn failed_try(&self, open: &Open, command: &str, text: &str) -> Result<(), String> {
        let event = format!("{command} failed");
        self.event(&open.head, &event)?;
        if self.count(&open.head, &event)? < TRIES {
            self.log(open, &format!("{event}: {}", text.trim()));
            return Ok(());
        }
        let what = format!("`{command}` failed three times at this head. The last time:");
        self.end_with(open, &what, text)
    }

    /// The linters take the versions that the head itself pins, which can differ
    /// from those of main. Without them they would fail as if by the code.
    /// Says whether they are there.
    fn install_tools(&self, open: &Open) -> Result<bool, String> {
        if self.count(&open.head, "tools")? > 0 {
            return Ok(true);
        }
        let argv = ["make", "--no-print-directory", "validate-tools"];
        let step = publish::closed(&Step::new("tools", &self.heads.root, &argv));
        let (code, text) = step.map_or_else(|why| (None, why), |step| self.call(&step));
        if code != Some(0) {
            self.failed_try(open, "make validate-tools", &text)?;
            return Ok(false);
        }
        self.event(&open.head, "tools").map(|()| true)
    }

    /// The result of a request, with a look at every other pull request
    /// meanwhile. One for a head that was replaced is cancelled, unless somebody
    /// else asked for it too.
    fn wait_for(&self, request: &Request, open: &Open) -> Result<String, String> {
        let name = format!("refs/pull/{}/head", open.number);
        loop {
            let alive = request.is_alive()?;
            if let Some(status) = request.status() {
                return Ok(status);
            }
            if !alive {
                return Ok("the validation ended without a result".to_owned());
            }
            let askers = fs::read_dir(request.path("deadlines")).map_or(2, Iterator::count);
            let now = self.heads.remote_ref(&name);
            if askers < 2 && now.is_ok_and(|now| now.is_some_and(|now| now != open.head)) {
                write_whole(&request.path(CANCEL), "the head was replaced")?;
            }
            if let Err(why) = self.look(Some(&open.head)) {
                println!("{} {why}", self.host.now());
            }
            self.host.sleep(PAUSE);
        }
    }

    /// Say once for a head that the machine keeps it from being validated, at
    /// the first problem: whoever waits for its checks has a deadline.
    fn tell_of_machine(&self, open: &Open, status: &str) -> Result<(), String> {
        if self.count(&open.head, "told")? > 0 {
            return Ok(());
        }
        let why = publish::reason(self.host, &self.home, status);
        self.comment(open, &format!("A problem of the Mac, which says nothing about the code. No check is reported, and the worker tries again once the Mac is fit.\n\n{why}"))?;
        self.event(&open.head, "told")
    }

    /// The same as `end`, with the output of a program as it may be published.
    fn end_with(&self, open: &Open, what: &str, output: &str) -> Result<(), String> {
        let text = format!("{what}\n{output}");
        self.end(open, &publish::reason(self.host, &self.home, &text))
    }

    /// Say on the pull request why nothing more happens at this head. What it
    /// says is kept, so that a comment that fails is only sent again.
    fn end(&self, open: &Open, why: &str) -> Result<(), String> {
        let failure = self.failure(&open.head)?.map_or_else(String::new, |why| {
            format!("\n\nIts validation failed twice in the same step:\n\n{why}")
        });
        write_whole(&self.file(&open.head, "end"), &format!("{why}{failure}"))?;
        self.event(&open.head, "end")?;
        self.tell_the_end(open)
    }

    fn tell_the_end(&self, open: &Open) -> Result<(), String> {
        let why = fs::read_to_string(self.file(&open.head, "end"))
            .map_err(|error| format!("the reason of the end: {error}"))?;
        self.comment(open, &why)?;
        self.event(&open.head, "final")
    }

    fn comment(&self, open: &Open, why: &str) -> Result<(), String> {
        let body = self.home.join("comment.md");
        let text = format!(
            "The worker of `make validate`, at {}:\n\n{why}\n",
            open.head
        );
        write_whole(&body, &text)?;
        let body = body.display().to_string();
        let number = open.number.to_string();
        gh(
            &self.heads,
            &["pr", "comment", &number, "--body-file", &body],
        )
        .map(drop)
    }

    fn event(&self, head: &str, event: &str) -> Result<(), String> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("events.tsv"))
            .and_then(|mut file| writeln!(file, "{}\t{head}\t{event}", self.host.now()))
            .map_err(|error| error.to_string())
    }

    /// Every event so far, the oldest first.
    fn events(&self) -> Result<Vec<Event>, String> {
        let text = match fs::read_to_string(self.home.join("events.tsv")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read.map_err(|error| error.to_string())?,
        };
        let parse = |line: &str| {
            let mut words = line.splitn(3, '\t');
            Some(Event {
                time: words.next()?.parse().ok()?,
                head: words.next()?.to_owned(),
                name: words.next()?.to_owned(),
            })
        };
        Ok(text.lines().filter_map(parse).collect())
    }

    /// The times of an event of a head.
    fn times(&self, head: &str, name: &str) -> Result<Vec<u64>, String> {
        let events = self.events()?.into_iter();
        Ok(events
            .filter(|event| event.head == head && event.name == name)
            .map(|event| event.time)
            .collect())
    }

    fn count(&self, head: &str, name: &str) -> Result<usize, String> {
        self.times(head, name).map(|times| times.len())
    }

    fn first(&self, head: &str, name: &str) -> Result<u64, String> {
        let times = self.times(head, name)?;
        Ok(times.first().copied().unwrap_or_else(|| self.host.now()))
    }

    fn last(&self, head: &str, name: &str) -> Result<u64, String> {
        Ok(self.times(head, name)?.last().copied().unwrap_or(0))
    }
}

/// The event of checks that were seen after a start of this kind.
fn arrived(kind: &str) -> String {
    format!("{kind} arrived")
}

/// The request that a start left for this head. One that is gone or of another
/// commit has no result to wait for.
fn usable_request(asked: &Path, head: &str) -> Result<Request, String> {
    let directory = fs::read_to_string(asked).map_err(|_| "It left no request.")?;
    Request::at(PathBuf::from(directory.trim()))
        .filter(|request| request.directory.is_dir())
        .filter(|request| request.identity.split('-').next() == Some(head))
        .ok_or_else(|| "It left a request that is gone or of another commit.".to_owned())
}

struct Event {
    time: u64,
    head: String,
    name: String,
}

fn parse_open(line: &str) -> Option<Open> {
    let mut words = line.split('\t');
    let draft = words.next()? == "true";
    let number = words.next()?.parse().ok()?;
    let head = words.next().filter(|head| is_id(head))?.to_owned();
    let branch = words.next()?.to_owned();
    Some(Open {
        number,
        head,
        branch,
        draft,
    })
}

#[cfg(test)]
#[expect(
    clippy::significant_drop_tightening,
    reason = "a test keeps its Home, and so the lock in it, to its end"
)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home};
    use crate::git::receipt_of;
    use crate::pins::{FAILED, GIVER, REPORTED};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const OTHER: &str = "2222222222222222222222222222222222222222";
    const THIRD: &str = "3333333333333333333333333333333333333333";
    const BASE: &str = "9999999999999999999999999999999999999999";
    const PROOF: &str = "receipt-proof/x";

    /// What the fake GitHub and the fake validation say. A test changes it.
    /// Each commit is its own tree.
    struct Facts {
        /// The open pull requests: draft, number, head and branch.
        pulls: RefCell<Vec<(bool, u64, &'static str, &'static str)>>,
        receipts: RefCell<Vec<&'static str>>,
        /// The CI runs of every head, with their events. The suite of a run has
        /// its number.
        runs: RefCell<Vec<(u64, &'static str)>>,
        /// The newest run goes on.
        going_on: Cell<bool>,
        /// How often each run was started.
        attempt: Cell<u64>,
        /// The checks that stand in a suite: the suite, whether they were
        /// reported and are no jobs of CI, the name and its end.
        checks: RefCell<Vec<(u64, bool, &'static str, &'static str)>>,
        other_validation: Cell<bool>,
        /// The head has the driver of today.
        driver: Cell<bool>,
        /// A command that fails, its exit code and what it prints.
        failing: RefCell<Option<(&'static str, i32, &'static str)>>,
        asks: Cell<bool>,
        /// The request of a start is for this commit and not the head's.
        other_commit: Cell<Option<&'static str>>,
        /// The request of a start is gone.
        gone: Cell<bool>,
        /// How each validation ends, and the step that failed. The last stays.
        ends: RefCell<Vec<(&'static str, Option<&'static str>)>>,
        /// How many looks a validation takes.
        looks: Cell<usize>,
        /// The head was replaced.
        replaced: Cell<bool>,
        /// The validation that runs, with its lock and the looks left to it.
        running: RefCell<Option<(Request, File, usize)>>,
        /// The heads that were validated.
        validated: RefCell<Vec<String>>,
    }

    impl Facts {
        /// The nine as `receipt-check` reports them.
        fn nine(&self, suite: u64, how: &'static str) {
            let nine = REPORTED.map(|name| (suite, true, name, how));
            self.checks.borrow_mut().extend(nine);
        }

        /// The nine as CI's own jobs give them.
        fn nine_of_ci(&self, suite: u64, how: &'static str) {
            let nine = REPORTED.map(|name| (suite, false, name, how));
            self.checks.borrow_mut().extend(nine);
        }

        /// End the validation that runs, once enough looks have passed.
        fn go_on(&self) {
            let mut running = self.running.borrow_mut();
            if let Some((request, _alive, left)) = running.as_mut() {
                if *left > 0 {
                    *left -= 1;
                    return;
                }
                let mut ends = self.ends.borrow_mut();
                let (status, step) = if ends.len() > 1 {
                    ends.remove(0)
                } else {
                    ends[0]
                };
                if let Some(step) = step {
                    fs::write(request.path(FAILED_CHECK), step).expect("a failed check");
                }
                request.end(status).expect("a status");
                *running = None;
            }
        }

        fn answer(&self, root: &Path, line: &str) -> (Option<i32>, String) {
            if let Some((part, code, text)) = *self.failing.borrow()
                && line.contains(part)
            {
                return (Some(code), text.to_owned());
            }
            let commit = |end: &str| {
                let name = line.strip_suffix(end).unwrap_or_default();
                name.rsplit(' ').next().unwrap_or_default().to_owned()
            };
            let text = match line {
                _ if line.starts_with("gh pr list") => {
                    self.go_on();
                    let pulls = self.pulls.borrow();
                    let rows = pulls.iter().map(|(draft, number, head, branch)| {
                        format!("{draft}\t{number}\t{head}\t{branch}\n")
                    });
                    rows.collect()
                }
                _ if line.contains("/ci.yaml/runs?") => {
                    let runs = self.runs.borrow();
                    let (_, _, _, branch) = self.pulls.borrow()[0];
                    let attempt = self.attempt.get();
                    let rows = runs.iter().enumerate().map(|(at, (run, event))| {
                        let goes_on = self.going_on.get() && at + 1 == runs.len();
                        let status = if goes_on { "in_progress" } else { "completed" };
                        format!("{run}\t{run}\t{attempt}\t{status}\t{event}\ttrue\t\t{branch}\n")
                    });
                    rows.collect()
                }
                _ if line.contains("/check-runs?") => {
                    let checks = self.checks.borrow();
                    let rows = checks.iter().enumerate();
                    let rows = rows.map(|(id, (suite, reported, name, how))| {
                        format!("{id}\t{suite}\t{reported}\tcompleted\t{how}\t{name}\n")
                    });
                    rows.collect()
                }
                _ if line.contains("ls-remote") && line.contains("refs/heads/main") => {
                    format!("{BASE}\trefs/heads/main")
                }
                _ if line.contains("refs/pull/") && self.replaced.get() => {
                    format!("{BASE}\trefs/pull/7/head")
                }
                _ if line.contains("ls-remote") => {
                    let receipts = self.receipts.borrow();
                    let rows = receipts
                        .iter()
                        .map(|tree| format!("{tree}\t{}\n", receipt_of(tree)));
                    rows.collect()
                }
                _ if line.ends_with("^{tree}") => commit("^{tree}"),
                _ if line.contains("origin/main^") => BASE.to_owned(),
                _ if line.contains("merge-tree") => BASE.to_owned(),
                _ if line.contains("--format=%P") => BASE.to_owned(),
                _ if line.contains(&format!(":{GIVER}")) => "ci".to_owned(),
                _ if line.contains(GIVER) => "a file".to_owned(),
                _ if line.contains("ls-tree") && self.driver.get() => "a file".to_owned(),
                _ if line.contains("diff --quiet") && self.other_validation.get() => {
                    return (Some(1), String::new());
                }
                _ if line.contains(" checkout ") => {
                    let head = commit("");
                    self.validated.borrow_mut().push(head);
                    String::new()
                }
                _ if line.contains(" validate ARGS=") && self.asks.get() => {
                    let queue = Queue::open(root.join("state")).expect("queue");
                    let validated = self.validated.borrow();
                    let head = validated.last().expect("a checkout").as_str();
                    let commit = self.other_commit.get().unwrap_or(head);
                    let (request, alive) = queue.add(&format!("{commit}-x")).expect("request");
                    fs::write(request.path("deadlines").join("1"), "1").expect("asker");
                    let asked = root.join(ASKED);
                    fs::create_dir_all(asked.parent().expect("parent")).expect("directory");
                    fs::write(asked, request.directory.display().to_string()).expect("asked");
                    if self.gone.get() {
                        fs::remove_dir_all(&request.directory).expect("gone");
                        return (Some(0), String::new());
                    }
                    *self.running.borrow_mut() = Some((request, alive, self.looks.get()));
                    if self.looks.get() == 0 {
                        self.go_on();
                    }
                    String::new()
                }
                _ => String::new(),
            };
            (Some(0), text)
        }
    }

    struct Scene {
        home: Home,
        host: FakeHost,
        facts: Rc<Facts>,
    }

    impl Scene {
        /// One pull request without a receipt, whose validation passes.
        fn new() -> Self {
            let home = Home::new(tempfile::tempdir().expect("home"));
            let facts = Rc::new(Facts {
                pulls: RefCell::new(vec![(false, 7, HEAD, PROOF)]),
                receipts: RefCell::default(),
                runs: RefCell::new(vec![(1, "pull_request")]),
                going_on: Cell::new(false),
                attempt: Cell::new(1),
                checks: RefCell::default(),
                other_validation: Cell::new(false),
                driver: Cell::new(true),
                failing: RefCell::default(),
                asks: Cell::new(true),
                other_commit: Cell::default(),
                gone: Cell::new(false),
                ends: RefCell::new(vec![("PASS in 5 s\n", None)]),
                looks: Cell::new(0),
                replaced: Cell::new(false),
                running: RefCell::default(),
                validated: RefCell::default(),
            });
            let host = FakeHost::default();
            host.clock.set(1_000);
            let known = Rc::clone(&facts);
            let root = home.path().to_owned();
            host.answers(move |line| Some(known.answer(&root, line)));
            Self { home, host, facts }
        }

        fn ends(&self, ends: &[(&'static str, Option<&'static str>)]) {
            *self.facts.ends.borrow_mut() = ends.to_vec();
        }

        /// One whose validation was confirmed to fail, with nothing delivered.
        fn failed() -> Self {
            let scene = Self::new();
            scene.ends(&[(
                "FAIL tests failed, see /Users/a/log\nit broke\nfseventsd of this Mac: 1M\n",
                Some("tests"),
            )]);
            for _ in 0..CONFIRMED {
                assert_eq!(scene.asked("gh workflow run"), 0);
                scene.round();
            }
            scene
        }

        /// A worker that has just started, so nothing but the files carries over
        /// from one round to the next.
        fn watch(&self) -> Watch<'_> {
            Watch {
                host: &self.host,
                home: self.home.path().to_owned(),
                heads: Git::new(&self.host, self.home.path()),
            }
        }

        fn round(&self) {
            self.watch().round().expect("a round");
        }

        /// So many rounds, each after the time that a started check gets.
        fn rounds(&self, count: usize) {
            for _ in 0..count {
                self.round();
                self.host.clock.set(self.host.clock.get() + CHECK_S);
            }
        }

        fn asked(&self, part: &str) -> usize {
            let asked = self.host.asked.borrow();
            asked.iter().filter(|line| line.contains(part)).count()
        }

        fn comment(&self) -> String {
            fs::read_to_string(self.home.path().join("comment.md")).expect("a comment")
        }
    }

    #[test]
    fn a_receipt_needs_no_validation_and_missing_checks_are_asked_again() {
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.round();
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 1, "it still runs");
        scene.rounds(6);
        assert_eq!(scene.asked("gh workflow run"), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("did not arrive"));
        assert_eq!(scene.asked("make --no-print-directory"), 0);
    }

    #[test]
    fn checks_that_came_are_not_asked_again() {
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.rounds(1);
        scene.facts.nine(1, "success");
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);
    }

    #[test]
    fn checks_that_were_taken_back_are_asked_for_again_with_all_tries() {
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.rounds(TRIES);
        for asked in [TRIES, TRIES + 1] {
            assert_eq!(scene.asked("gh workflow run"), asked);
            scene.facts.nine(1, "success");
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), asked, "they are there");
            let taken_back = (1, true, FAILED, "null");
            scene.facts.checks.borrow_mut().push(taken_back);
            scene.rounds(1);
        }
        assert_eq!(scene.asked("gh workflow run"), TRIES + 2);
        assert_eq!(scene.asked("gh pr comment"), 0);
    }

    #[test]
    fn checks_in_an_older_ci_run_do_not_count_until_it_is_deleted() {
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.rounds(1);
        scene.facts.nine(1, "success");
        scene.facts.runs.borrow_mut().push((2, "pull_request"));
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("`gh run delete 1`"));

        scene.facts.runs.borrow_mut().remove(0);
        scene.facts.checks.borrow_mut().clear();
        scene.rounds(1);
        assert_eq!(scene.asked("gh workflow run"), 2);
        scene.facts.nine(2, "success");
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 2);
    }

    #[test]
    fn only_a_run_that_holds_the_checks_is_named_for_deletion() {
        let by_hand = (2, "workflow_dispatch");
        // A later run by hand, which holds nothing, changes nothing.
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.facts.runs.borrow_mut().push(by_hand);
        scene.rounds(1);
        scene.facts.nine(1, "success");
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);

        // An earlier one gets the checks.
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        *scene.facts.runs.borrow_mut() = vec![by_hand, (3, "pull_request")];
        scene.rounds(1);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0, "none is seen yet");
        scene.facts.nine(2, "success");
        scene.rounds(3);
        assert_eq!(scene.asked("gh pr comment"), 1);
        let told = scene.comment();
        assert!(told.contains("`gh run delete 2`"), "{told}");
        assert!(!told.contains("delete 3"), "{told}");
    }

    #[test]
    fn a_run_whose_own_jobs_passed_all_nine_is_not_named_for_deletion() {
        let scene = Scene::new();
        scene.facts.receipts.borrow_mut().push(HEAD);
        *scene.facts.runs.borrow_mut() = vec![(2, "workflow_dispatch"), (3, "pull_request")];
        scene.facts.nine_of_ci(2, "success");
        scene.rounds(1);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);
        scene.facts.nine(3, "success");
        scene.rounds(3);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);

        // The same for a failure, which also a job of CI can give.
        let scene = Scene::failed();
        *scene.facts.runs.borrow_mut() = vec![(2, "workflow_dispatch"), (3, "pull_request")];
        scene.facts.nine_of_ci(2, "failure");
        scene.rounds(1);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);
    }

    #[test]
    fn each_run_that_ci_ends_gets_one_comparison_with_its_own_suite() {
        let passed = || {
            let scene = Scene::new();
            scene.facts.receipts.borrow_mut().push(HEAD);
            (scene, "success")
        };
        for (scene, how) in [passed(), (Scene::failed(), "failure")] {
            *scene.facts.pulls.borrow_mut() = vec![(false, 7, HEAD, "7-feature")];
            scene.facts.going_on.set(true);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 0, "CI runs");
            scene.facts.going_on.set(false);
            scene.facts.nine_of_ci(1, how);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 1);
            assert_eq!(scene.asked("-f suite=1"), 1);

            // Another run is queued before the workflow has looked.
            scene.facts.runs.borrow_mut().push((2, "pull_request"));
            scene.facts.going_on.set(true);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 1, "the newest is queued");
            scene.facts.nine_of_ci(2, how);
            scene.facts.going_on.set(false);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 2);
            assert_eq!(scene.asked("-f suite=2"), 1);

            // The same run is started again, and shows its old jobs meanwhile.
            scene.facts.attempt.set(2);
            scene.facts.going_on.set(true);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 2);
            scene.facts.going_on.set(false);
            scene.rounds(3);
            assert_eq!(scene.asked("gh workflow run"), 3);
            assert_eq!(scene.asked("-f suite=2"), 2);
            assert_eq!(scene.asked("gh pr comment"), 0);
        }
    }

    #[test]
    fn a_missing_receipt_is_made_by_the_heads_own_driver_in_time() {
        let scene = Scene::new();
        scene.round();
        let deadline = 1_000 + DEADLINE_S;
        let line = format!("validate ARGS=--automatic --deadline {deadline}");
        assert_eq!(scene.asked(&line), 1);
        assert_eq!(*scene.facts.validated.borrow(), [HEAD]);
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked(&format!("head={HEAD}")), 1);
    }

    #[test]
    fn a_pass_whose_receipt_main_does_not_find_is_not_repeated_for_ever() {
        let scene = Scene::new();
        scene.rounds(6);
        assert_eq!(scene.asked(" validate ARGS="), TRIES);
        assert_eq!(scene.asked("gh workflow run"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("finds no receipt of it"));
    }

    #[test]
    fn a_head_with_an_older_driver_is_told_to_merge_main() {
        let scene = Scene::new();
        scene.facts.driver.set(false);
        scene.rounds(3);
        assert_eq!(scene.asked("make --no-print-directory"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("Merge main into it"));
    }

    #[test]
    fn a_confirmed_failure_that_arrives_is_reported_once() {
        let scene = Scene::failed();
        scene.rounds(1);
        assert_eq!(scene.asked("failure=tests failed"), 1);
        assert_eq!(scene.asked("/Users/a"), 0);
        assert_eq!(scene.asked("of this Mac"), 0);
        scene
            .facts
            .checks
            .borrow_mut()
            .push((1, true, FAILED, "failure"));
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);
        assert_eq!(scene.asked(" validate ARGS="), CONFIRMED);
    }

    #[test]
    fn a_worker_that_dies_after_the_second_failure_loses_nothing() {
        let scene = Scene::new();
        scene.ends(&[("FAIL tests failed\nit broke\n", Some("tests"))]);
        scene.round();
        // The next worker records the second failure and dies at once.
        let recorded = scene.watch().event(HEAD, "failed tests");
        recorded.expect("an event");
        assert!(!scene.watch().file(HEAD, "failure").exists());
        scene.round();
        assert_eq!(scene.asked(" validate ARGS="), 1);
        assert_eq!(scene.asked("failure=tests failed"), 1);
        assert_eq!(scene.asked("it broke"), 1);
    }

    #[test]
    fn a_confirmed_failure_that_is_dropped_is_reported_again() {
        let scene = Scene::failed();
        scene.rounds(2);
        assert_eq!(scene.asked("gh workflow run"), 2);
        scene
            .facts
            .checks
            .borrow_mut()
            .push((1, true, FAILED, "failure"));
        scene.rounds(3);
        assert_eq!(scene.asked("gh workflow run"), 2);

        let scene = Scene::failed();
        scene.rounds(6);
        assert_eq!(scene.asked("gh workflow run"), TRIES);
        assert_eq!(scene.asked(" validate ARGS="), CONFIRMED);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("it broke"), "{}", scene.comment());
    }

    #[test]
    fn a_confirmed_failure_that_is_refused_is_never_validated_again() {
        let scene = Scene::failed();
        *scene.facts.failing.borrow_mut() = Some(("gh workflow run", 1, "HTTP 502"));
        scene.rounds(6);
        assert_eq!(scene.asked("gh workflow run"), TRIES);
        assert_eq!(scene.asked(" validate ARGS="), CONFIRMED);
        assert_eq!(scene.asked("gh pr comment"), 1);
        let told = scene.comment();
        assert!(
            told.contains("HTTP 502") && told.contains("it broke"),
            "{told}"
        );
    }

    #[test]
    fn a_confirmed_failure_that_is_only_recorded_needs_one_start() {
        let scene = Scene::failed();
        *scene.facts.pulls.borrow_mut() = vec![(false, 7, HEAD, "7-feature")];
        scene.facts.nine_of_ci(1, "failure");
        *scene.facts.failing.borrow_mut() = Some(("gh workflow run", 1, "HTTP 502"));
        scene.rounds(1);
        *scene.facts.failing.borrow_mut() = None;
        scene.rounds(5);
        assert_eq!(scene.asked("gh workflow run"), 2);
        assert_eq!(scene.asked("gh pr comment"), 0);
    }

    #[test]
    fn failures_of_different_steps_confirm_nothing() {
        let scene = Scene::new();
        scene.ends(&[
            ("FAIL linters failed\n", Some("linters")),
            ("FAIL tests failed\n", Some("tests")),
            ("FAIL linters failed\n", Some("linters")),
        ]);
        scene.rounds(2);
        assert_eq!(scene.asked("gh workflow run"), 0);
        scene.rounds(2);
        assert_eq!(scene.asked("failure=linters failed"), 1);

        let scene = Scene::new();
        scene.ends(&[
            ("FAIL linters failed\n", Some("linters")),
            ("FAIL tests failed\n", Some("tests")),
            ("FAIL clippy failed\n", Some("clippy")),
        ]);
        scene.rounds(6);
        assert_eq!(scene.asked(" validate ARGS="), TRIES);
        assert_eq!(scene.asked("gh workflow run"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("in another step"));
    }

    #[test]
    fn a_problem_of_the_machine_is_told_at_once_and_reports_no_check() {
        let scene = Scene::new();
        scene.ends(&[("MACHINE fseventsd grew\nfseventsd of this Mac: 1M\n", None)]);
        scene.round();
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("fseventsd grew"));
        assert!(!scene.comment().contains("of this Mac"));
        scene.rounds(5);
        assert_eq!(scene.asked(" validate ARGS="), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 2);
        assert_eq!(scene.asked("gh workflow run"), 0);
    }

    #[test]
    fn each_kind_of_failed_attempt_is_limited_and_told_with_its_output() {
        // The command that fails, and what the comment names.
        for (part, named) in [
            ("validate-tools", "`make validate-tools` failed three times"),
            (" validate ARGS=", "`make validate` failed three times"),
        ] {
            for hangs in [false, true] {
                let scene = Scene::new();
                if hangs {
                    scene.host.hanging.set(Some(part));
                } else {
                    let text = "error: no such field";
                    *scene.facts.failing.borrow_mut() = Some((part, 2, text));
                }
                scene.rounds(6);
                assert_eq!(scene.asked(part), TRIES, "{part}");
                assert_eq!(scene.asked("gh pr comment"), 1);
                let told = scene.comment();
                let output = if hangs {
                    "did not end within"
                } else {
                    "no such field"
                };
                assert!(told.contains(named) && told.contains(output), "{told}");
                assert!(!told.contains("problem of the Mac"), "{told}");
            }
        }
        let scene = Scene::new();
        scene.facts.asks.set(false);
        scene.rounds(6);
        assert_eq!(scene.asked(" validate ARGS="), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("It left no request"));
        for (gone, other_commit) in [(true, None), (false, Some(OTHER))] {
            let scene = Scene::new();
            scene.facts.gone.set(gone);
            scene.facts.other_commit.set(other_commit);
            scene.rounds(6);
            assert_eq!(scene.asked(" validate ARGS="), TRIES);
            assert_eq!(scene.asked("gh pr comment"), 1);
            let told = scene.comment();
            assert!(told.contains("gone or of another commit"), "{told}");
        }
    }

    #[test]
    fn a_problem_of_the_machine_counts_though_its_comment_fails() {
        let scene = Scene::new();
        scene.ends(&[("MACHINE fseventsd grew\n", None)]);
        *scene.facts.failing.borrow_mut() = Some(("gh pr comment", 1, "HTTP 502"));
        scene.rounds(6);
        assert_eq!(scene.asked(" validate ARGS="), TRIES);
        *scene.facts.failing.borrow_mut() = None;
        let before = scene.asked("gh pr comment");
        scene.rounds(3);
        assert_eq!(scene.asked("gh pr comment"), before + 1);
        let told = scene.comment();
        assert!(told.contains("each time"), "{told}");
        assert!(told.contains("fseventsd grew"), "{told}");
    }

    #[test]
    fn a_comment_that_fails_is_sent_again_and_nothing_else_is() {
        let scene = Scene::new();
        *scene.facts.failing.borrow_mut() = Some(("validate-tools", 2, "no network"));
        scene.rounds(TRIES - 1);
        scene.host.hanging.set(Some("gh pr comment"));
        scene.rounds(3);
        scene.host.hanging.set(None);
        scene.rounds(3);
        assert_eq!(scene.asked("validate-tools"), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 4);
        assert!(scene.comment().contains("no network"));
    }

    #[test]
    fn a_hold_of_the_guard_is_told_once_and_costs_no_try() {
        let scene = Scene::new();
        let held = "FAIL MACHINE fseventsd grew\nmake: *** [validate] Error 1";
        *scene.facts.failing.borrow_mut() = Some((" validate ARGS=", 2, held));
        scene.rounds(5);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("A problem of the Mac"));
        *scene.facts.failing.borrow_mut() = None;
        scene.round();
        assert_eq!(scene.facts.validated.borrow().len(), 6);
        assert!(scene.home.path().join(ASKED).exists(), "it was validated");
        assert_eq!(scene.asked("validate-tools"), 1, "they are kept");
    }

    #[test]
    fn a_head_found_earlier_keeps_its_place() {
        let scene = Scene::new();
        scene.ends(&[("MACHINE fseventsd grew\n", None)]);
        *scene.facts.pulls.borrow_mut() = vec![(true, 9, HEAD, PROOF), (false, 8, OTHER, PROOF)];
        scene.round();
        // It is ready and older, but it came later.
        scene
            .facts
            .pulls
            .borrow_mut()
            .push((false, 1, THIRD, PROOF));
        scene.rounds(8);
        // Each worker has just started, and each head has three tries.
        let expected = [[OTHER; TRIES], [HEAD; TRIES], [THIRD; TRIES]].concat();
        assert_eq!(*scene.facts.validated.borrow(), expected);
    }

    #[test]
    fn the_others_are_looked_after_while_a_validation_runs() {
        let scene = Scene::new();
        scene.facts.looks.set(3);
        *scene.facts.pulls.borrow_mut() = vec![(false, 7, HEAD, PROOF)];
        let watch = scene.watch();
        let open = watch.look(None).expect("a look");
        // They come once it runs: one is covered, one has no receipt.
        *scene.facts.pulls.borrow_mut() = vec![
            (false, 7, HEAD, PROOF),
            (false, 8, OTHER, PROOF),
            (false, 9, THIRD, PROOF),
        ];
        scene.facts.receipts.borrow_mut().push(OTHER);
        assert_eq!(watch.validate(&open[0]), Ok(true));
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked(&format!("head={OTHER}")), 1);
        assert_eq!(*scene.facts.validated.borrow(), [HEAD], "one at a time");
        assert_eq!(watch.count(THIRD, SEEN), Ok(1), "it has its place");
    }

    #[test]
    fn a_head_that_was_replaced_is_cancelled_unless_somebody_else_asked() {
        for (askers, cancelled) in [(1, true), (2, false)] {
            let scene = Scene::new();
            scene.facts.replaced.set(true);
            scene.facts.looks.set(1);
            scene.ends(&[("FAIL cancelled\n", None)]);
            let queue = Queue::open(scene.home.path().join("state")).expect("queue");
            let (request, alive) = queue.add("x").expect("request");
            for asker in 1..=askers {
                let path = request.path("deadlines").join(asker.to_string());
                fs::write(path, "1").expect("asker");
            }
            *scene.facts.running.borrow_mut() = Some((request.clone(), alive, 1));
            let open = parse_open(&format!("false\t7\t{HEAD}\tx")).expect("open");
            let ended = scene.watch().wait_for(&request, &open);
            assert_eq!(ended, Ok("FAIL cancelled\n".to_owned()));
            assert_eq!(request.path(CANCEL).exists(), cancelled);
        }
    }

    #[test]
    fn another_validation_on_main_updates_the_branch_once() {
        let scene = Scene::new();
        scene.facts.other_validation.set(true);
        scene.rounds(3);
        assert_eq!(scene.asked("pulls/7/update-branch"), 1);
        assert_eq!(scene.asked(&format!("expected_head_sha={HEAD}")), 1);
        assert_eq!(scene.asked("make --no-print-directory"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
    }

    #[test]
    fn a_draft_gets_no_checks_by_a_receipt_from_before_another_validation() {
        let scene = Scene::new();
        *scene.facts.pulls.borrow_mut() = vec![(true, 7, HEAD, PROOF)];
        scene.facts.receipts.borrow_mut().push(HEAD);
        scene.facts.other_validation.set(true);
        scene.rounds(1);
        assert_eq!(scene.asked("gh workflow run"), 0);
        assert_eq!(scene.asked("pulls/7/update-branch"), 1);
    }

    #[test]
    fn those_ready_come_first_and_then_the_oldest() {
        let scene = Scene::new();
        *scene.facts.pulls.borrow_mut() = vec![
            (true, 1, HEAD, "x"),
            (false, 9, HEAD, "x"),
            (false, 4, HEAD, "x"),
        ];
        let open = scene.watch().open().expect("the open ones");
        let numbers: Vec<u64> = open.iter().map(|open| open.number).collect();
        assert_eq!(numbers, [4, 9, 1]);
        assert!(scene.host.was_asked("--author @me"));
    }
}
