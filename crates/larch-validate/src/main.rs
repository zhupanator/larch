//! `make validate`: check everything on the Mac and publish a receipt.
//!
//! For larch's own development only; no release holds it. It uses the standard
//! library alone, so `rustc` builds it in seconds and the linters don't wait
//! for Cargo. See `docs/validate.md`.

mod checks;
mod children;
mod covered;
#[path = "../../larch-core/src/credential_names.rs"]
mod credential_names;
#[cfg(test)]
mod fake;
mod fsevents;
mod git;
mod heavy;
mod host;
mod pins;
mod publish;
mod queue;
mod quick;
mod report;
mod run;
mod suite;
mod tools;
mod watch;
mod worker;

use std::cell::Cell;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use git::Git;
use host::{Host, Machine};
use queue::{Queue, Request, write_whole};
use worker::{Settings, Worker};

/// Names the request that `wait` waits for, in the clone that asked.
const ASKED: &str = "target/validate/request";
/// The request of which a waiter of this clone was told a test that failed early.
const TOLD: &str = "target/validate/told";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            println!("FAIL {why}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(arguments: &[String]) -> Result<(), String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let machine = Machine {
        own_groups: false,
        answer_within: host::CALL,
    };
    let (verb, rest) = arguments
        .split_first()
        .ok_or("usage: larch-validate start|wait|quick|tools|check|watch")?;
    match verb.as_str() {
        "start" => start(&machine, &root, &Options::parse(rest)?)?,
        "wait" => println!("{}", wait(&machine, &root)?),
        "quick" => {
            look_after_pull_requests(&machine, &root);
            quick::run(&machine, &root, memory_limit_kib()?)?;
        }
        "heavy" => heavy(rest)?,
        "heavy-worker" => {
            let [name, limit_s, argv @ ..] = rest else {
                return Err("usage: larch-validate heavy NAME SECONDS PROGRAM...".to_owned());
            };
            let limit_s = limit_s.parse().map_err(|_| "LIMIT needs whole seconds")?;
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            let host = Machine {
                own_groups: true,
                answer_within: host::CALL,
            };
            // The asker holds the other end, so this ends with it.
            let asker =
                std::thread::spawn(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink()));
            let wanted = || !asker.is_finished();
            let told = heavy::run(&host, &wanted, &open_queue()?, &root, name, limit_s, &argv)?;
            println!("{told}");
        }
        "tools" => tools::install(&machine, &tools::directory()?, &root)?,
        "check" => report::check(&machine, &root, rest)?,
        "watch" => watch::ensure(&open_queue()?, &Git::new(&machine, &root).remote_url()?)?,
        "supervise" => {
            let [url] = rest else {
                return Err("a supervisor is started by `watch` alone".to_owned());
            };
            watch::supervise(&machine, &open_queue()?, url)?;
        }
        "watch-worker" => watch::work(&machine, &open_queue()?, &root)?,
        "worker" => work(&root, rest)?,
        "record" => suite::record(rest)?,
        _ => return Err(format!("unknown command {verb}")),
    }
    Ok(())
}

/// Have a worker of its own process group do a heavy run, and wait for it. Ctrl-C
/// or a caller's time limit ends this process, and then the worker stops the run.
fn heavy(arguments: &[String]) -> Result<(), String> {
    let myself = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(myself); // lint-subprocess-via-runner: ok the worker outlives its parent, in a crate without dependencies
    command
        .arg("heavy-worker")
        .args(arguments)
        .stdin(Stdio::piped())
        .process_group(0);
    host::withhold_credentials(&mut command, false);
    let mut worker = command.spawn().map_err(|error| error.to_string())?;
    // `wait` would close it.
    let _held = worker.stdin.take();
    let status = worker.wait().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("the heavy run has no pass, see above".to_owned())
    }
}

/// How large `fseventsd` may grow: `LARCH_VALIDATE_MEMORY_MB`, else 1 GB.
fn memory_limit_kib() -> Result<u64, String> {
    let Some(text) = std::env::var_os("LARCH_VALIDATE_MEMORY_MB") else {
        return Ok(pins::MEMORY_LIMIT_KIB);
    };
    text.to_str()
        .and_then(|text| text.parse::<u64>().ok())
        .and_then(|megabytes| megabytes.checked_mul(1024))
        .filter(|limit| *limit > 0)
        .ok_or_else(|| "LARCH_VALIDATE_MEMORY_MB needs a number of megabytes".to_owned())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    threads: Option<u32>,
    measure: bool,
    automatic: bool,
    progress: Option<PathBuf>,
    deadline: Option<u64>,
    /// The pull request whose checks the result answers.
    pr: Option<u64>,
}

impl Options {
    fn parse(arguments: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut words = arguments.iter();
        while let Some(word) = words.next() {
            let mut value = || words.next().ok_or_else(|| format!("{word} needs a value"));
            let number = |text: &String| text.parse().map_err(|_| format!("{text} is no number"));
            match word.as_str() {
                "--measure" => options.measure = true,
                "--automatic" => options.automatic = true,
                "--threads" => {
                    options.threads =
                        Some(value()?.parse().map_err(|_| "--threads needs a number")?);
                }
                "--deadline" => options.deadline = Some(number(value()?)?),
                "--pr" => options.pr = Some(number(value()?)?),
                "--progress" => options.progress = Some(PathBuf::from(value()?)),
                _ => return Err(format!("unknown option {word}")),
            }
        }
        if options.threads == Some(0) {
            return Err("--threads needs at least 1".to_owned());
        }
        if options
            .progress
            .as_ref()
            .is_some_and(|path| !path.is_absolute() || !path.is_dir())
        {
            return Err("--progress needs the absolute path of a directory".to_owned());
        }
        Ok(options)
    }
}

fn open_queue() -> Result<Queue, String> {
    let root = std::env::var_os("LARCH_VALIDATE_STATE").map_or_else(
        || {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".cache/larch-validate"))
                .ok_or_else(|| "HOME is not set".to_owned())
        },
        |path| Ok(PathBuf::from(path)),
    )?;
    Queue::open(root)
}

/// Start the supervisor of the worker, whose trouble is not the caller's.
fn look_after_pull_requests(host: &Machine, root: &Path) {
    let started = Git::new(host, root)
        .remote_url()
        .and_then(|url| watch::ensure(&open_queue()?, &url));
    if let Err(why) = started {
        println!("the worker for open pull requests was not started: {why}");
    }
}

fn start(host: &Machine, root: &Path, options: &Options) -> Result<(), String> {
    let git = Git::new(host, root);
    let wanted = git.checkout()?;
    tools::refuse_missing(host, &tools::directory()?, root)?;
    let limit = memory_limit_kib()?;
    let queue = open_queue()?;
    if !options.automatic {
        look_after_pull_requests(host, root);
    }
    if options.automatic
        && let Some(why) = worker::hold(host, &queue, limit)?
    {
        return Err(format!(
            "MACHINE {why}: no automatic request until the memory has fallen"
        ));
    }
    let mut hasher = DefaultHasher::new();
    (git.remote_url()?, pins::CONTRACT, options.threads).hash(&mut hasher);
    let mut identity = format!("{}-{:016x}", wanted.commit, hasher.finish());
    if options.measure {
        identity = format!("{identity}-measured-{}-{}", std::process::id(), host.now());
    }
    let lock = queue.lock()?;
    let (request, word) = if let Some(live) = queue.live(&identity)? {
        note(&live, options, host)?;
        (live, "joined")
    } else {
        let (request, alive) = queue.add(&identity)?;
        note(&request, options, host)?;
        spawn(root, &request, alive, options)?;
        (request, "started")
    };
    drop(lock);
    let asked = root.join(ASKED);
    fs::create_dir_all(root.join("target/validate")).map_err(|error| error.to_string())?;
    write_whole(&asked, &request.directory.display().to_string())?;
    println!("{word} the validation of {}", wanted.commit);
    println!("progress: {}", request.path("progress").display());
    println!("now run `make validate-wait` until it says PASS or FAIL");
    if let Some(number) = options.pr {
        println!(
            "a pass starts the check of #{number}; a failure is confirmed first, by the worker for open pull requests"
        );
    }
    Ok(())
}

/// Leave what this asker wants of the request, beside what others want.
fn note(request: &Request, options: &Options, host: &dyn Host) -> Result<(), String> {
    let name = std::process::id().to_string();
    let deadline = options
        .deadline
        .unwrap_or_else(|| host.now() + pins::DEADLINE_S);
    write_whole(
        &request.path("deadlines").join(&name),
        &deadline.to_string(),
    )?;
    if let Some(number) = options.pr {
        write_whole(&request.path("prs").join(number.to_string()), &name)?;
    }
    if let Some(directory) = &options.progress {
        write_whole(
            &request.path("keep").join(&name),
            &directory.display().to_string(),
        )?;
    }
    Ok(())
}

/// Start the worker. It holds the `alive` lock as its standard input, so the
/// lock is never free between the two processes and ends with the worker.
fn spawn(root: &Path, request: &Request, alive: File, options: &Options) -> Result<(), String> {
    let log = File::create(request.path("worker.log")).map_err(|error| error.to_string())?;
    let errors = log.try_clone().map_err(|error| error.to_string())?;
    let myself = std::env::current_exe().map_err(|error| error.to_string())?;
    let threads = options
        .threads
        .unwrap_or(pins::ALL_TEST_THREADS)
        .to_string();
    let mut command = Command::new(myself); // lint-subprocess-via-runner: ok the worker outlives its parent, in a crate without dependencies
    command
        .arg("worker")
        .arg(&request.directory)
        .arg(threads)
        .arg(if options.measure { "measure" } else { "check" })
        .current_dir(root)
        .stdin(Stdio::from(alive))
        .stdout(log)
        .stderr(errors)
        .process_group(0);
    host::withhold_credentials(&mut command, true);
    command.spawn().map_err(|error| error.to_string())?;
    Ok(())
}

fn work(root: &Path, arguments: &[String]) -> Result<(), String> {
    let [directory, threads, mode] = arguments else {
        return Err("a worker is started by `start` alone".to_owned());
    };
    let request = Request::at(PathBuf::from(directory)).ok_or("no request directory")?;
    let queue = open_queue()?;
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let named = request
        .identity
        .split('-')
        .next()
        .unwrap_or_default()
        .to_owned();
    let found = Git::new(&host, root).checkout().and_then(|wanted| {
        if wanted.commit == named {
            Ok(wanted)
        } else {
            Err("the checkout moved before the validation began".to_owned())
        }
    });
    let wanted = match found {
        Ok(wanted) => wanted,
        Err(why) => return request.end(&format!("FAIL {why}\n")),
    };
    let settings = Settings {
        threads: threads.parse().map_err(|_| "no number of threads")?,
        measure: mode == "measure",
        memory_limit_kib: memory_limit_kib()?,
    };
    let signs = Cell::new((0, host.now()));
    let one = Worker {
        host: &host,
        queue: &queue,
        request,
        root: root.to_owned(),
        wanted,
        settings,
        signs,
    };
    let ended = one.work();
    if let Err(why) = &ended {
        one.request.end(&format!("FAIL {why}\n"))?;
    }
    ended
}

/// Wait for the request that this clone asked, and say `WAIT` or `PASS`. A
/// failure is the error.
fn wait(host: &dyn Host, root: &Path) -> Result<String, String> {
    let directory = fs::read_to_string(root.join(ASKED))
        .map_err(|_| "nothing was asked in this clone; run `make validate`")?;
    let request = Request::at(PathBuf::from(directory.trim())).ok_or("no request directory")?;
    let began = host.now();
    loop {
        // Look at the worker first: it writes the status before it ends.
        let alive = request.is_alive()?;
        if let Some(status) = request.status() {
            return tell(&Git::new(host, root), &request, &status);
        }
        if !alive {
            children::stop(host, &request.directory)?;
            return Err(format!(
                "the validation ended without a result, see {}; run `make validate` again",
                request.path("worker.log").display()
            ));
        }
        let progress = fs::read_to_string(request.path("progress")).unwrap_or_default();
        // Without the note every call would say it at once, so it is left out then.
        if let Some(failed) = already_failed(&progress)
            && fs::read_to_string(root.join(TOLD)).ok().as_ref() != Some(&directory)
            && write_whole(&root.join(TOLD), &directory).is_ok()
        {
            return Ok(format!("WAIT {failed}; the other tests go on"));
        }
        if host.now() >= began + pins::WAIT_S {
            let last = progress.lines().last().unwrap_or("not begun");
            return Ok(format!("WAIT {last}"));
        }
        host.sleep(Duration::from_secs(1));
    }
}

/// The first line on a failed test, once it is written whole.
fn already_failed(progress: &str) -> Option<&str> {
    let (whole, _) = progress.rsplit_once('\n')?;
    whole.lines().find(|line| {
        line.split_once(' ')
            .is_some_and(|(_time, said)| said.starts_with(run::ALREADY))
    })
}

/// What a waiter is told of a result, unless the checkout is another by now.
fn tell(git: &Git, request: &Request, status: &str) -> Result<String, String> {
    let head = git.head()?;
    if !request.identity.starts_with(&head) {
        return Err(format!(
            "this result is not of {head}; run `make validate` again"
        ));
    }
    let status = status.trim_end();
    if status.starts_with("PASS") {
        return Ok(status.to_owned());
    }
    let why = status.strip_prefix("MACHINE").map_or_else(
        || {
            let why = status.strip_prefix("FAIL ");
            why.unwrap_or("the result can't be read").to_owned()
        },
        |why| format!("machine problem, no failed test:{why}"),
    );
    Err(match fs::read_to_string(request.path(worker::FAILED_TOO)) {
        Ok(others) => format!("{why}\n\n== In the same run:\n{}", others.trim_end()),
        Err(_) => why,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home};

    const HEAD: &str = "1111111111111111111111111111111111111111";

    /// A clone that asked for a validation of `HEAD`, which is under way.
    fn asked() -> (Home, Request, File, FakeHost) {
        let clone = Home::new(tempfile::tempdir().expect("home"));
        let queue = Queue::open(clone.path().join("state")).expect("queue");
        let (request, alive) = queue.add(&format!("{HEAD}-x")).expect("request");
        let asked = clone.path().join(ASKED);
        fs::create_dir_all(asked.parent().expect("parent")).expect("directory");
        fs::write(asked, request.directory.display().to_string()).expect("asked");
        let host = FakeHost::default();
        host.answers(|_| Some((Some(0), HEAD.to_owned())));
        (clone, request, alive, host)
    }

    #[test]
    fn a_waiter_returns_within_its_limit_and_can_ask_again() {
        let (clone, request, _alive, host) = asked();
        fs::write(request.path("progress"), "1 clippy started\n").expect("progress");
        assert_eq!(
            wait(&host, clone.path()),
            Ok("WAIT 1 clippy started".to_owned())
        );
        assert_eq!(host.clock.get(), pins::WAIT_S);
        request.end("PASS in 5 s\n").expect("end");
        for _ in 0..2 {
            assert_eq!(wait(&host, clone.path()), Ok("PASS in 5 s".to_owned()));
        }
    }

    #[test]
    fn a_waiter_is_told_once_of_a_test_that_failed_while_others_go_on() {
        let (clone, request, _alive, host) = asked();
        let progress = "1 build passed in 5 s\n2 failed already: a::b of c, see d\n3 e passed\n";
        fs::write(request.path("progress"), progress).expect("progress");
        let told = "WAIT 2 failed already: a::b of c, see d; the other tests go on";
        assert_eq!(wait(&host, clone.path()), Ok(told.to_owned()));
        assert_eq!(host.clock.get(), 0, "it says so at once");
        assert_eq!(wait(&host, clone.path()), Ok("WAIT 3 e passed".to_owned()));
        assert_eq!(host.clock.get(), pins::WAIT_S);
        // Who can't note it waits as before, and is told no end.
        fs::remove_file(clone.path().join(TOLD)).expect("told");
        fs::create_dir(clone.path().join(TOLD)).expect("in the way");
        assert_eq!(wait(&host, clone.path()), Ok("WAIT 3 e passed".to_owned()));
        fs::remove_dir(clone.path().join(TOLD)).expect("away");
        for other in ["2 failed already: a::", "2 x said failed already: a\n", ""] {
            assert_eq!(already_failed(other), None, "{other}");
        }
        // An end is told in place of it.
        request.end("FAIL tests failed\n").expect("end");
        assert_eq!(wait(&host, clone.path()), Err("tests failed".to_owned()));
    }

    #[test]
    fn a_waiter_tells_a_failed_check_from_a_machine_problem() {
        let (clone, request, _alive, host) = asked();
        request.end("MACHINE fseventsd grew\n").expect("end");
        assert_eq!(
            wait(&host, clone.path()),
            Err("machine problem, no failed test: fseventsd grew".to_owned())
        );
        let (clone, request, _alive, host) = asked();
        request.end("FAIL clippy failed\n").expect("end");
        assert_eq!(wait(&host, clone.path()), Err("clippy failed".to_owned()));
        fs::write(request.path(worker::FAILED_TOO), "build failed\n").expect("another");
        assert_eq!(
            wait(&host, clone.path()),
            Err("clippy failed\n\n== In the same run:\nbuild failed".to_owned())
        );
    }

    #[test]
    fn a_waiter_reports_a_dead_worker_and_a_result_of_another_commit() {
        let (clone, _request, alive, host) = asked();
        drop(alive);
        let why = wait(&host, clone.path()).expect_err("the worker is dead");
        assert!(why.contains("ended without a result"), "{why}");

        let (clone, request, _alive, host) = asked();
        request.end("PASS in 5 s\n").expect("end");
        fs::write(request.path(worker::FAILED_TOO), "build failed\n").expect("another");
        host.answers(|_| Some((Some(0), HEAD.replace('1', "2"))));
        let why = wait(&host, clone.path()).expect_err("another commit");
        assert!(why.contains("this result is not of 2222"), "{why}");
        assert!(!why.contains("build failed"), "{why}");
    }
}
