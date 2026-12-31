//! `make validate`: check everything on the Mac and publish a receipt.
//!
//! For larch's own development only; no release holds it. It uses the standard
//! library alone, so `rustc` builds it in seconds and the linters don't wait
//! for Cargo. See `docs/validate.md`.

mod checks;
mod children;
mod compile;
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
mod push;
mod queue;
mod quick;
mod report;
mod run;
mod sets;
mod suite;
mod tools;
mod trees;
mod worker;

use std::cell::Cell;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use git::{Checkout, Git};
use host::{Host, Machine, Step};
use queue::{Class, Queue, Request, write_whole};
use sets::Tests;
use worker::{Settings, Worked, Worker};

/// Names the request that `wait` waits for, in the clone that asked: one for each
/// run of tests, so that the pass of a smaller one is not taken for a larger one's.
fn asked_by(tests: Tests) -> PathBuf {
    PathBuf::from(format!("target/validate/request-{}", tests.name()))
}
/// The request of which a waiter of this clone was told a test that failed early.
const TOLD: &str = "target/validate/told";

/// Begins the answer of a `wait` whose request the queue has cleared away. It is neither a
/// pass nor a failure, and has an exit code of its own.
const UNKNOWN: &str = "UNKNOWN ";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) if why.starts_with(UNKNOWN) => {
            println!("{why}");
            ExitCode::from(3)
        }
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
        .ok_or("usage: larch-validate start|wait|quick|push-check|tools|check|recall")?;
    match verb.as_str() {
        "start" => start(&machine, &root, &Options::parse(rest)?)?,
        "wait" => println!("{}", wait(&machine, &root, tests_of(rest)?)?),
        "quick" => detached("quick-worker", rest, "the quick run has no pass, see above")?,
        "quick-worker" => quick_worker(&root, rest)?,
        "push-check" => detached(
            "push-worker",
            rest,
            "push-check has found faults, see above",
        )?,
        "push-worker" => push_worker(&root)?,
        "shared" => detached(
            "shared-worker",
            rest,
            "the command has not passed, see above",
        )?,
        "shared-worker" => shared_worker(&root, rest)?,
        "heavy" => detached("heavy-worker", rest, "the heavy run has no pass, see above")?,
        "heavy-worker" => heavy_worker(&root, rest)?,
        "tools" => tools::install(&machine, &tools::directory()?, &root)?,
        "check" => report::check(&machine, &root, rest)?,
        "recall" => report::recall(&machine, &root)?,
        "worker" => work(&root, rest)?,
        "clean" => println!("{}", clean(&root, rest)?),
        "record" => suite::record(rest)?,
        _ => return Err(format!("unknown command {verb}")),
    }
    Ok(())
}

/// Have a worker of its own process group do a heavy or quick run, and wait for it.
/// Ctrl-C or a caller's time limit ends this process, and then the worker stops the
/// run.
fn detached(worker: &str, arguments: &[String], no_pass: &str) -> Result<(), String> {
    let myself = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(myself); // lint-subprocess-via-runner: ok the worker outlives its parent, in a crate without dependencies
    command
        .arg(worker)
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
        Err(no_pass.to_owned())
    }
}

/// End a worker with all told, or without it when nobody is there. `main` would print the
/// failure itself, and could wait for a reader for ever.
fn end_worker(ended: Result<(), String>, wanted: &dyn Fn() -> bool) {
    let failed = ended.is_err();
    if let Err(why) = ended {
        run::tell(&format!("FAIL {why}"));
    }
    run::all_told(wanted);
    if failed {
        std::process::exit(1);
    }
}

/// Whether the process that started this worker still runs: it holds the other end of
/// the worker's standard input.
fn asker() -> impl Fn() -> bool {
    let asker = std::thread::spawn(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink()));
    move || !asker.is_finished()
}

/// The worker of `quick`, in its own process group.
fn quick_worker(root: &Path, arguments: &[String]) -> Result<(), String> {
    let options = Options::parse(arguments)?;
    let class = options.of_quick()?;
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let (queue, limit) = (open_queue()?, memory_limit_kib()?);
    let wanted = asker();
    let ended = quick::run(&host, root, &queue, limit, options.tests, class, &wanted);
    end_worker(ended, &wanted);
    Ok(())
}

/// The worker of `push-check`, in its own process group.
fn push_worker(root: &Path) -> Result<(), String> {
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let (state, wanted) = (state()?, asker());
    end_worker(push::check(&host, root, &state, &wanted), &wanted);
    Ok(())
}

/// The worker of `shared [--repair] [--asap] -- PROGRAM...`, in its own process group.
fn shared_worker(root: &Path, arguments: &[String]) -> Result<(), String> {
    let end = arguments.iter().position(|word| word == "--");
    let (options, argv) = arguments.split_at(end.unwrap_or(arguments.len()));
    let class = Options::parse(options)?.of_quick()?;
    let argv: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    if argv.is_empty() {
        return Err("usage: larch-validate shared [--repair] [--asap] -- PROGRAM...".to_owned());
    }
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let (queue, limit) = (open_queue()?, memory_limit_kib()?);
    let mut step =
        checks::quick_test(root, &argv).unwrap_or_else(|| Step::new("command", root, &argv));
    step.keeps_settings = true;
    let wanted = asker();
    let ended = quick::command(&host, &queue, limit, class, step, &wanted);
    end_worker(ended, &wanted);
    Ok(())
}

/// The worker of `heavy`, in its own process group.
fn heavy_worker(root: &Path, arguments: &[String]) -> Result<(), String> {
    let (clean, shown, arguments) = match arguments {
        [option, others @ ..] if option == "--clean" => (true, false, others),
        [option, others @ ..] if option == "--shown" => (false, true, others),
        all => (false, false, all),
    };
    let [name, limit_s, argv @ ..] = arguments else {
        return Err(
            "usage: larch-validate heavy [--clean|--shown] NAME SECONDS PROGRAM...".to_owned(),
        );
    };
    let limit_s = limit_s.parse().map_err(|_| "LIMIT needs whole seconds")?;
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let one = heavy::Asked {
        name,
        limit_s,
        clean,
        shown,
        argv: &argv,
    };
    let wanted = asker();
    let ended = heavy::run(&host, &wanted, &run::tell, &open_queue()?, root, &one);
    end_worker(ended.map(|told| run::tell(&told)), &wanted);
    Ok(())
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
    progress: Option<PathBuf>,
    /// The pull request whose checks the result answers.
    pr: Option<u64>,
    tests: Tests,
    /// It repairs a red main.
    repair: bool,
    /// The operator asked to have it early.
    asap: bool,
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
                "--repair" => options.repair = true,
                "--asap" => options.asap = true,
                "--threads" => {
                    options.threads =
                        Some(value()?.parse().map_err(|_| "--threads needs a number")?);
                }
                "--pr" => options.pr = Some(number(value()?)?),
                "--tests" => options.tests = Tests::named(value()?)?,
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

    const fn class(&self) -> Class {
        if self.repair {
            Class::Repair
        } else if self.asap {
            Class::Urgent
        } else if self.measure {
            Class::Heavy
        } else {
            Class::Validation
        }
    }

    /// The class of a quick run, which takes no other options.
    fn of_quick(&self) -> Result<Class, String> {
        let known = Self {
            tests: self.tests,
            repair: self.repair,
            asap: self.asap,
            ..Self::default()
        };
        if *self != known {
            return Err(
                "usage: larch-validate quick [--tests mac|all] [--repair] [--asap]".to_owned(),
            );
        }
        Ok(match self.class() {
            Class::Validation => Class::Quick,
            urgent => urgent,
        })
    }

    /// The pull request to check after a pass. Only all tests answer for one.
    fn answered(&self) -> Option<u64> {
        self.pr.filter(|_| self.tests == Tests::All)
    }
}

/// What `wait` is to wait for.
fn tests_of(arguments: &[String]) -> Result<Tests, String> {
    match arguments {
        [] => Ok(Tests::default()),
        [option, name] if option == "--tests" => Tests::named(name),
        _ => Err("usage: larch-validate wait [--tests mac|all]".to_owned()),
    }
}

fn open_queue() -> Result<Queue, String> {
    Queue::open(state()?)
}

/// Where the queue and the folders of the validations are.
fn state() -> Result<PathBuf, String> {
    std::env::var_os("LARCH_VALIDATE_STATE").map_or_else(
        || {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".cache/larch-validate"))
                .ok_or_else(|| "HOME is not set".to_owned())
        },
        |path| Ok(PathBuf::from(path)),
    )
}

fn start(host: &Machine, root: &Path, options: &Options) -> Result<(), String> {
    let git = Git::new(host, root);
    let wanted = git.checkout()?;
    let tools = tools::directory()?;
    tools::refuse_missing(host, &tools, root)?;
    // The worker reads it too, but only its log would tell of a mistake.
    let limit = memory_limit_kib()?;
    let queue = open_queue()?;
    let (commit, tree) = (&wanted.commit, &wanted.tree);
    fs::create_dir_all(root.join("target/validate")).map_err(|error| error.to_string())?;
    // The branch can leave the commit before the turn comes.
    let asked = trees::Asked::take(host, root, commit)?;
    let mut hasher = DefaultHasher::new();
    // The word keeps an older larch from joining: it would run in the clone itself.
    let settings = (
        "folders",
        &asked.origin,
        pins::CONTRACT,
        options.threads,
        options.tests.name(),
    );
    settings.hash(&mut hasher);
    let mut identity = format!("{commit}-{:016x}-{tree}", hasher.finish());
    if options.measure {
        identity = format!("{identity}-measured-{}-{}", std::process::id(), host.now());
    }
    let lock = queue.lock()?;
    let branch = git.branch()?;
    // Another asker can have gone on to a later commit, which has to stay.
    if git.checkout()? != wanted {
        let again = options.tests.call("validate");
        return Err(format!("the checkout moved meanwhile; run `{again}` again"));
    }
    // Who measures, or is on no branch, wants this commit whatever comes later.
    let mine = (!options.measure && !branch.is_empty()).then(|| {
        let (root, tools) = (root.display(), tools.display());
        let (threads, tests) = (options.threads, options.tests.name());
        // A request goes on as the program of the later commit, which must read
        // what this one hands it.
        let (contract, origin) = (pins::CONTRACT, &asked.origin);
        format!(
            "{root}\n{branch}\n{threads:?}\n{tools}\n{limit}\n{contract} {tests} folders\n{origin}"
        )
    });
    let renewed =
        |mine: &String| queue.renewed(mine, &identity, options.class(), &|old| asked.give(old));
    let (request, word) = if let Some(live) = queue.live(&identity)? {
        live.raise(options.class())?;
        note(&live, options, host, mine.as_deref())?;
        (live, "joined")
    } else if let Some(waiting) = mine.as_ref().map(renewed).transpose()?.flatten() {
        note(&waiting, options, host, mine.as_deref())?;
        (waiting, "put in the place of an earlier commit:")
    } else {
        let (request, alive) = queue.add(&identity, options.class(), host.now())?;
        asked.give(&request)?;
        note(&request, options, host, mine.as_deref())?;
        write_whole(&request.path("clone"), &root.display().to_string())?;
        spawn(root, &request, alive, options)?;
        (request, "started")
    };
    write_whole(
        &root.join(asked_by(options.tests)),
        &request.directory.display().to_string(),
    )?;
    let _ = fs::remove_file(root.join(ASKED_BEFORE));
    drop(lock);
    let tests = options.tests.name();
    println!("{word} the validation of {}, TESTS={tests}", wanted.commit);
    println!("progress: {}", request.path("progress").display());
    let wait = options.tests.call("validate-wait");
    println!("now run `{wait}` until it says PASS or FAIL");
    if let Some(number) = options.answered() {
        println!("a pass starts the check of #{number}; only `{wait}` tells of a failure");
    } else if let Some(number) = options.pr {
        println!("no check of #{number} is started: only a run with TESTS=all answers for one");
    }
    Ok(())
}

/// Leave what this asker wants of the request, beside what others want.
/// `asker` is the clone, its branch and the settings, unless this very commit is
/// wanted.
fn note(
    request: &Request,
    options: &Options,
    host: &dyn Host,
    asker: Option<&str>,
) -> Result<(), String> {
    // A pid can come again.
    let name = format!("{}-{}", std::process::id(), host.now());
    let deadline = host.now() + pins::DEADLINE_S;
    write_whole(
        &request.path("deadlines").join(&name),
        &deadline.to_string(),
    )?;
    write_whole(
        &request.path("askers").join(&name),
        asker.unwrap_or_default(),
    )?;
    if let Some(number) = options.answered() {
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
    let program = queue::hand_program(request, &request.identity)?;
    let threads = options
        .threads
        .unwrap_or(pins::ALL_TEST_THREADS)
        .to_string();
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok the worker outlives its parent, in a crate without dependencies
    command
        .arg("worker")
        .arg(&request.directory)
        .arg(&request.identity)
        .arg(threads)
        .arg(if options.measure { "measure" } else { "check" })
        .arg("0")
        .arg(options.tests.name())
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
    let [directory, identity, threads, mode, told, tests] = arguments else {
        return Err("a worker is started by `start` alone".to_owned());
    };
    let request = Request {
        directory: PathBuf::from(directory),
        identity: identity.clone(),
    };
    let queue = open_queue()?;
    let host = Machine {
        own_groups: true,
        answer_within: host::CALL,
    };
    let mut named = identity.split('-').map(ToOwned::to_owned);
    let (Some(commit), Some(_settings), Some(tree)) = (named.next(), named.next(), named.next())
    else {
        return Err("a worker is started by `start` alone".to_owned());
    };
    let wanted = Checkout { commit, tree };
    let settings = Settings {
        threads: threads.parse().map_err(|_| "no number of threads")?,
        measure: mode == "measure",
        tests: Tests::named(tests)?,
        memory_limit_kib: memory_limit_kib()?,
    };
    let signs = Cell::new((told.parse().map_err(|_| "no count")?, host.now()));
    let one = Worker {
        host: &host,
        queue: &queue,
        request,
        clone: root.to_owned(),
        root: trees::tree(&queue, root),
        wanted,
        settings,
        signs,
    };
    let ended = one.work();
    if let Ok(Worked::OnAnother(identity)) = &ended {
        // This process goes on as the larch-validate of that commit. So the lock
        // and the place are never free.
        let told = one.signs.get().0.to_string();
        let mut later = Command::new(one.request.path(&queue::program_of(identity))); // lint-subprocess-via-runner: ok it is this process, in a crate without dependencies
        later.args(["worker", directory, identity, threads, mode, &told, tests]);
        host::withhold_credentials(&mut later, true);
        let why = later.exec(); // lint-subprocess-via-runner: ok as above
        let why = format!("the worker can't go on: {why}");
        one.request.end(&format!("FAIL {why}\n"))?;
        return Err(why);
    }
    if let Err(why) = &ended {
        one.request.end(&format!("FAIL {why}\n"))?;
    }
    ended.map(drop)
}

/// Where a driver from before the sets noted the request of the clone. A `wait` for
/// it would now ask for another run.
const ASKED_BEFORE: &str = "target/validate/request";

/// Remove the folder in which the validations of this clone run. As a clean-up of the
/// queue, whose state directory can be named: a heavy run doesn't hand its settings on.
fn clean(root: &Path, state: &[String]) -> Result<String, String> {
    let queue = match state {
        [] => open_queue()?,
        [state] => Queue::open(PathBuf::from(state))?,
        _ => return Err("usage: larch-validate clean [state directory]".to_owned()),
    };
    let folder = trees::tree(&queue, root);
    let what = if trees::remove_of(&queue, root)? {
        "removed"
    } else {
        "there is no"
    };
    Ok(format!("{what} {}", folder.display()))
}

/// Wait for the request that this clone asked, and say `WAIT` or `PASS`. A
/// failure is the error.
fn wait(host: &dyn Host, root: &Path, tests: Tests) -> Result<String, String> {
    let again = tests.call("validate");
    if root.join(ASKED_BEFORE).exists() {
        return Err(format!(
            "the last validation of this clone was asked before the change of #10286; run `{again}`"
        ));
    }
    let directory = fs::read_to_string(root.join(asked_by(tests)))
        .map_err(|_| format!("nothing was asked in this clone with these tests; run `{again}`"))?;
    let request = Request::at(PathBuf::from(directory.trim())).ok_or("no request directory")?;
    match wait_for(host, root, tests, &directory, &request) {
        // At any moment of the wait, but not once a result was read.
        Err(_) if !request.directory.exists() => {
            let told = cleared(&Git::new(host, root), tests);
            if noted(root, tests)? == directory {
                told
            } else {
                Ok(ANOTHER.to_owned())
            }
        }
        told => told?,
    }
}

/// The request directory that this clone has noted.
fn noted(root: &Path, tests: Tests) -> Result<String, String> {
    fs::read_to_string(root.join(asked_by(tests)))
        .map_err(|error| format!("what was asked can't be read: {error}"))
}

const ANOTHER: &str = "WAIT this clone has asked for another validation now";

/// `wait` for `request`, whose `directory` the clone has noted. The inner result is what
/// the waiter is told, the outer error is trouble to find it out.
fn wait_for(
    host: &dyn Host,
    root: &Path,
    tests: Tests,
    directory: &str,
    request: &Request,
) -> Result<Result<String, String>, String> {
    let again = tests.call("validate");
    let began = host.now();
    loop {
        // Look at the worker first: it writes the status before it ends.
        let alive = request.is_alive()?;
        let status = request.status();
        // Last, since the clone can have asked for its next commit meanwhile.
        if noted(root, tests)? != directory {
            return Ok(Ok(ANOTHER.to_owned()));
        }
        // With a result, the commit no longer changes.
        let now = Request::at(request.directory.clone()).ok_or("no request directory")?;
        // It is another one too once the queue has cleared the request away.
        if now.identity != request.identity && request.directory.exists() {
            return Ok(Ok(
                "WAIT its place in the queue has a later commit now".to_owned()
            ));
        }
        if let Some(status) = status {
            return Ok(tell(&Git::new(host, root), request, &status, tests));
        }
        if !alive {
            children::stop(host, &request.directory)?;
            return Err(format!(
                "the validation ended without a result, see {}; run `{again}` again",
                request.path("worker.log").display()
            ));
        }
        let progress = fs::read_to_string(request.path("progress")).unwrap_or_default();
        // Without the note every call would say it at once, so it is left out then.
        if let Some(failed) = already_failed(&progress)
            && fs::read_to_string(root.join(TOLD)).ok().as_deref() != Some(directory)
            && write_whole(&root.join(TOLD), directory).is_ok()
        {
            return Ok(Ok(format!("WAIT {failed}; the other tests go on")));
        }
        if host.now() >= began + pins::WAIT_S {
            let last = progress.lines().last().unwrap_or("not begun");
            return Ok(Ok(format!("WAIT {last}")));
        }
        host.sleep(Duration::from_secs(1));
    }
}

/// What is known of the commit that the clone is at, once its request is gone: the queue
/// keeps the last ones alone. Only a receipt of this very commit is a pass. One of another
/// commit with the same files says nothing of the way to this one, which is scanned too.
fn cleared(git: &Git, tests: Tests) -> Result<String, String> {
    let at = git.at()?;
    let passed = git.has_own_receipt(&at, tests)?;
    let now = git.at()?;
    if passed && now == at {
        let (head, tests) = (at.commit, tests.name());
        return Ok(format!("PASS {head} has a receipt with TESTS={tests}"));
    }
    Err(format!(
        "{UNKNOWN}the queue has cleared away what was asked here, and {} has no receipt of its own; run `{}` again",
        now.commit,
        tests.call("validate")
    ))
}

/// The first line on a failed test, once it is written whole.
fn already_failed(progress: &str) -> Option<&str> {
    let (whole, _) = progress.rsplit_once('\n')?;
    whole.lines().find(|line| {
        line.split_once(' ')
            .is_some_and(|(_time, said)| said.starts_with(run::ALREADY))
    })
}

/// What a waiter is told of a result. When the checkout is another by now, it
/// is no answer for it, but a failure is still told, as the other commit's.
fn tell(git: &Git, request: &Request, status: &str, tests: Tests) -> Result<String, String> {
    let head = git.head()?;
    let told = told(request, status);
    let mut last_first = status.lines().rev();
    let judged = last_first.find_map(|line| line.strip_prefix(worker::JUDGED));
    let commit = judged.unwrap_or_else(|| request.identity.split('-').next().unwrap_or_default());
    if commit == head {
        return told;
    }
    let again = tests.call("validate");
    let passed = if told.is_ok() { "passed" } else { "ended" };
    let other = format!(
        "the validation of {commit} has {passed}. That is no result for {head}, where this clone is now: run `{again}` for it"
    );
    Err(match told {
        Ok(_) => other,
        Err(why) => format!("{other}\n\n== The validation of {commit} ended with:\n{why}"),
    })
}

fn told(request: &Request, status: &str) -> Result<String, String> {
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
        let (request, alive) = queue
            .add(&format!("{HEAD}-x"), Class::Validation, 0)
            .expect("request");
        let asked = clone.path().join(asked_by(Tests::Mac));
        fs::create_dir_all(asked.parent().expect("parent")).expect("directory");
        fs::write(asked, request.directory.display().to_string()).expect("asked");
        let host = FakeHost::default();
        host.answers(|_| Some((Some(0), HEAD.to_owned())));
        (clone, request, alive, host)
    }

    #[test]
    fn a_repair_goes_before_everything_else_that_is_said_of_a_request() {
        for (words, class) in [
            ("", Class::Validation),
            ("--measure", Class::Heavy),
            ("--measure --asap", Class::Urgent),
            ("--asap --repair", Class::Repair),
        ] {
            let words: Vec<String> = words.split_whitespace().map(ToOwned::to_owned).collect();
            let options = Options::parse(&words).expect("options");
            assert_eq!(options.class(), class, "{words:?}");
            let quick = match class {
                Class::Validation => Ok(Class::Quick),
                _ if options.measure => Err(()),
                urgent => Ok(urgent),
            };
            assert_eq!(options.of_quick().map_err(drop), quick, "{words:?}");
        }
    }

    #[test]
    fn a_waiter_returns_within_its_limit_and_can_ask_again() {
        let (clone, request, _alive, host) = asked();
        fs::write(request.path("progress"), "1 clippy started\n").expect("progress");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Ok("WAIT 1 clippy started".to_owned())
        );
        assert_eq!(host.clock.get(), pins::WAIT_S);
        request.end("PASS in 5 s\n").expect("end");
        for _ in 0..2 {
            assert_eq!(
                wait(&host, clone.path(), Tests::Mac),
                Ok("PASS in 5 s".to_owned())
            );
        }
    }

    #[test]
    fn a_wait_for_a_request_from_before_the_sets_takes_no_other_for_it() {
        let (clone, request, _alive, host) = asked();
        request.end("PASS in 5 s\n").expect("end");
        fs::write(clone.path().join(ASKED_BEFORE), "/old").expect("old");
        let why = wait(&host, clone.path(), Tests::Mac).expect_err("refused");
        assert!(why.ends_with("run `make validate`"), "{why}");
    }

    #[test]
    fn a_waiter_is_told_once_of_a_test_that_failed_while_others_go_on() {
        let (clone, request, _alive, host) = asked();
        let progress = "1 build passed in 5 s\n2 failed already: a::b of c, see d\n3 e passed\n";
        fs::write(request.path("progress"), progress).expect("progress");
        let told = "WAIT 2 failed already: a::b of c, see d; the other tests go on";
        assert_eq!(wait(&host, clone.path(), Tests::Mac), Ok(told.to_owned()));
        assert_eq!(host.clock.get(), 0, "it says so at once");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Ok("WAIT 3 e passed".to_owned())
        );
        assert_eq!(host.clock.get(), pins::WAIT_S);
        // Who can't note it waits as before, and is told no end.
        fs::remove_file(clone.path().join(TOLD)).expect("told");
        fs::create_dir(clone.path().join(TOLD)).expect("in the way");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Ok("WAIT 3 e passed".to_owned())
        );
        fs::remove_dir(clone.path().join(TOLD)).expect("away");
        for other in ["2 failed already: a::", "2 x said failed already: a\n", ""] {
            assert_eq!(already_failed(other), None, "{other}");
        }
        // An end is told in place of it.
        request.end("FAIL tests failed\n").expect("end");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Err("tests failed".to_owned())
        );
    }

    #[test]
    fn a_waiter_whose_request_is_cleared_away_is_told_of_a_receipt_of_its_commit_alone() {
        let another = "b".repeat(40);
        let of = |commit: &str, tests| format!("{commit}\t{}\n", git::receipt_of(HEAD, tests));
        let own = of(HEAD, Tests::Mac);
        let others = of(&another, Tests::Mac);
        for (receipts, moves, start) in [
            (own.clone(), false, "PASS "),
            (others.clone(), false, UNKNOWN),
            (others + &of(HEAD, Tests::All), false, "PASS "),
            (own, true, UNKNOWN),
            (String::new(), false, UNKNOWN),
        ] {
            let (clone, request, alive, host) = asked();
            drop(alive);
            fs::remove_dir_all(&request.directory).expect("cleared");
            let (answer, later) = (receipts.clone(), another.clone());
            let looked = std::cell::Cell::new(false);
            host.answers(move |line| {
                let text = if line.starts_with("git ls-remote") {
                    looked.set(true);
                    answer.clone()
                } else if moves && looked.get() && line.contains("HEAD^{commit}") {
                    later.clone()
                } else {
                    HEAD.to_owned()
                };
                Some((Some(0), text))
            });
            let (Ok(told) | Err(told)) = wait(&host, clone.path(), Tests::Mac);
            assert!(told.starts_with(start), "{receipts} {moves}: {told}");
            assert!(!request.directory.exists());
        }
    }

    #[test]
    fn a_waiter_is_told_at_once_that_a_later_commit_has_its_place() {
        let (clone, request, _alive, host) = asked();
        *host.appears.borrow_mut() = Some((3, request.path("wanted")));
        let told = wait(&host, clone.path(), Tests::Mac).expect("no failure");
        assert!(told.contains("a later commit"), "{told}");
        assert!(host.clock.get() <= 4);
    }

    #[test]
    fn a_waiter_tells_a_failed_check_from_a_machine_problem() {
        let (clone, request, _alive, host) = asked();
        request.end("MACHINE fseventsd grew\n").expect("end");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Err("machine problem, no failed test: fseventsd grew".to_owned())
        );
        let (clone, request, _alive, host) = asked();
        request.end("FAIL clippy failed\n").expect("end");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Err("clippy failed".to_owned())
        );
        fs::write(request.path(worker::FAILED_TOO), "build failed\n").expect("another");
        assert_eq!(
            wait(&host, clone.path(), Tests::Mac),
            Err("clippy failed\n\n== In the same run:\nbuild failed".to_owned())
        );
    }

    #[test]
    fn a_waiter_reports_a_dead_worker_and_a_result_of_another_commit() {
        let (clone, _request, alive, host) = asked();
        drop(alive);
        let why = wait(&host, clone.path(), Tests::Mac).expect_err("the worker is dead");
        assert!(why.contains("ended without a result"), "{why}");

        let (clone, request, _alive, host) = asked();
        request.end("PASS in 5 s\n").expect("end");
        fs::write(request.path(worker::FAILED_TOO), "build failed\n").expect("another");
        host.answers(|_| Some((Some(0), HEAD.replace('1', "2"))));
        let why = wait(&host, clone.path(), Tests::Mac).expect_err("another commit");
        assert!(why.contains("That is no result for 2222"), "{why}");
        assert!(!why.contains("build failed"), "{why}");

        // The request has the identity of `HEAD`, but was for another commit.
        let (clone, request, _alive, host) = asked();
        let other = HEAD.replace('1', "2");
        let pass = format!("PASS in 9 s\n{}{other}\n", worker::JUDGED);
        request.end(&pass).expect("end");
        let why = wait(&host, clone.path(), Tests::Mac).expect_err("another commit");
        assert!(why.contains("That is no result for 1111"), "{why}");

        let (clone, request, _alive, host) = asked();
        request.end("FAIL clippy failed\n").expect("end");
        fs::write(request.path(worker::FAILED_TOO), "build failed\n").expect("another");
        host.answers(|_| Some((Some(0), HEAD.replace('1', "2"))));
        let why = wait(&host, clone.path(), Tests::Mac).expect_err("another commit");
        assert!(why.contains("That is no result for 2222"), "{why}");
        let of = format!("== The validation of {HEAD} ended with:\nclippy failed\n");
        assert!(why.contains(&of) && why.contains("build failed"), "{why}");
    }
}
