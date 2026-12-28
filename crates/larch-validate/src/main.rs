//! `make validate`: check everything on the Mac and publish a receipt.
//!
//! For larch's own development only; no release holds it. It uses the standard
//! library alone, so `rustc` builds it in seconds and the linters don't wait
//! for Cargo. See `docs/validate.md`.

mod checks;
mod children;
#[cfg(test)]
mod fake;
mod git;
mod host;
mod pins;
mod queue;
mod quick;
mod tools;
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

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&arguments) {
        Ok(code) => code,
        Err(why) => {
            println!("FAIL {why}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(arguments: &[String]) -> Result<ExitCode, String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let machine = Machine { own_groups: false };
    let (verb, rest) = arguments
        .split_first()
        .ok_or("usage: larch-validate start|wait|quick|tools")?;
    match verb.as_str() {
        "start" => start(&machine, &root, &Options::parse(rest)?)?,
        "wait" => return wait(&machine, &root),
        "quick" => quick::run(&machine, &root)?,
        "tools" => tools::install(&machine, &tools::directory()?, &root)?,
        "worker" => work(&root, rest)?,
        _ => return Err(format!("unknown command {verb}")),
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    threads: Option<u32>,
    measure: bool,
    automatic: bool,
    progress: Option<PathBuf>,
    deadline: Option<u64>,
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

fn start(host: &Machine, root: &Path, options: &Options) -> Result<(), String> {
    let git = Git::new(host, root);
    let wanted = git.checkout()?;
    tools::refuse_missing(host, &tools::directory()?, root)?;
    let queue = open_queue()?;
    if options.automatic
        && let Some(why) = worker::hold(host, &queue, pins::MEMORY_LIMIT_KIB)?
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
    let threads = options.threads.unwrap_or(pins::TEST_THREADS).to_string();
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
    command.spawn().map_err(|error| error.to_string())?;
    Ok(())
}

fn work(root: &Path, arguments: &[String]) -> Result<(), String> {
    let [directory, threads, mode] = arguments else {
        return Err("a worker is started by `start` alone".to_owned());
    };
    let request = Request::at(PathBuf::from(directory)).ok_or("no request directory")?;
    let queue = open_queue()?;
    let host = Machine { own_groups: true };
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
        ..Settings::default()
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

fn wait(host: &Machine, root: &Path) -> Result<ExitCode, String> {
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
        if host.now() >= began + pins::WAIT_S {
            let progress = fs::read_to_string(request.path("progress")).unwrap_or_default();
            println!("WAIT {}", progress.lines().last().unwrap_or("not begun"));
            return Ok(ExitCode::SUCCESS);
        }
        host.sleep(Duration::from_secs(1));
    }
}

/// Print a result as `PASS` or `FAIL`, unless the checkout is another by now.
fn tell(git: &Git, request: &Request, status: &str) -> Result<ExitCode, String> {
    let head = git.head()?;
    if !request.identity.starts_with(&head) {
        return Err(format!(
            "this result is not of {head}; run `make validate` again"
        ));
    }
    if let Some(why) = status.strip_prefix("MACHINE") {
        return Err(format!(
            "machine problem, no failed test:{}",
            why.trim_end()
        ));
    }
    println!("{}", status.trim_end());
    Ok(if status.starts_with("PASS") {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
