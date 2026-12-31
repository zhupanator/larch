//! `checks run` and `checks show` (#10053): one supported check for an agent,
//! with its real exit status, its whole log and a short answer.
//!
//! What the words of a check may be, what its output proves and how the answer
//! reads is `larch_core::checked_run`'s. This module owns the process, the
//! private files under `<tmpdir>/checks/<k>/` and the exit status.

use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, BufRead as _, BufReader, BufWriter, Read as _, Write},
    num::NonZeroUsize,
    os::unix::{
        ffi::OsStrExt as _,
        fs::{DirBuilderExt as _, OpenOptionsExt as _},
    },
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use clap::Args;
use larch_adapters::{GixRepository, ProcessSinks, runtime::LarchRuntime};
use larch_core::{
    ChildEnvironment, ExternalProgram, GitPath, ObjectId, ProcessError, ProcessErrorKind,
    ProcessOutput, ProcessRequest, RepositoryRead as _,
    checked_run::{
        CHECK_SCHEMA_VERSION, CheckCommand, CheckEnd, CheckProgram, CheckRecord, CheckStart,
        CheckState, EXIT_LEFT_TO_CI, EXIT_NO_TURN, EXIT_REFUSED, EXIT_UNPROVEN, EXIT_UNSUPPORTED,
        LineSource, Reader, Reading, Stream, Subject, Verdict, about, judge, one_line, page,
        render,
    },
    credential_names::is_credential,
    durable::flush,
    private_key_line, redact_output_line, redact_secrets, redact_secrets_streaming,
    review_engine::{
        checks::{Demand, earlier_pass, may_be_left},
        confirmed::{Output, Tail},
    },
};
use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};

use crate::{
    changed_files::accepted_base,
    child_process::{ShutdownScope, keep_exit_code, shutdown_exit_code},
    implement_epic_commands::urgent::step_urgency,
    programs::programs,
    review_engine_commands::checks::recorded,
};

mod demanding;
mod find;
pub mod lasting;
mod subject;
mod turn;

use turn::{Room, Turn};

pub use find::{find, last_of_each};

/// What the owners of other commands on the same records take from here.
pub mod records {
    pub use super::{
        Place, RESULT_FILE, asked_place, canonical_directory, check_directory, emit,
        find::launches, open_file, output_end, redact, reserve, result_of, start_of, starts,
        state_of, told, write_json,
    };
}

const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Longest line read whole, so that a secret is never cut in two. The rest of a
/// longer one stays in the raw log, and the view says so.
const LINE_BYTES: u64 = 8 * 1024 * 1024;
/// Longest line of the view; a longer line of output takes several. The last
/// line of each stream has to fit its share of an answer.
const VIEW_LINE_BYTES: usize = 900;
/// The view's index holds the place of every so many lines.
const INDEX_LINES: u64 = 512;

/// What a run by hand takes from the caller, beside the shared list.
pub const CALLER_ENVIRONMENT: [ChildEnvironment; 19] = [
    ChildEnvironment::XdgCacheHome,
    ChildEnvironment::XdgConfigHome,
    ChildEnvironment::CargoIncremental,
    ChildEnvironment::CargoProfileDevDebug,
    ChildEnvironment::CargoProfileTestDebug,
    ChildEnvironment::CargoHome,
    ChildEnvironment::RustupHome,
    ChildEnvironment::RustupToolchain,
    ChildEnvironment::CargoTargetDir,
    ChildEnvironment::PreCommitHome,
    ChildEnvironment::JavaHome,
    ChildEnvironment::GoPath,
    ChildEnvironment::GoRoot,
    ChildEnvironment::VirtualEnv,
    ChildEnvironment::CondaPrefix,
    ChildEnvironment::AndroidHome,
    ChildEnvironment::DotnetRoot,
    ChildEnvironment::PyenvRoot,
    ChildEnvironment::NvmDir,
];
/// How the name of a variable ends that tells a tool where something is or how
/// to work, and how many of them an answer names.
const OF_A_TOOL: [&str; 7] = [
    "_HOME", "_ROOT", "_DIR", "PATH", "FLAGS", "_OPTS", "_OPTIONS",
];
const SHOWN_VARIABLES: usize = 8;

const START_FILE: &str = "start.json";
pub const RESULT_FILE: &str = "result.json";
const LOCK_FILE: &str = "lock";
const STDOUT_FILE: &str = "stdout.log";
const STDERR_FILE: &str = "stderr.log";
pub const VIEW_FILE: &str = "redacted.log";

/// Arguments of `checks run`, and of `checks find`, which looks for the record
/// of a `checks run` with the same ones.
#[derive(Args, Debug)]
pub struct RunArguments {
    /// The checkout the check runs in: its top directory, absolute.
    #[arg(long)]
    repo_root: PathBuf,
    /// Run the check in this directory of the checkout, not in its top one. Not
    /// for make, which would take another makefile there.
    #[arg(long)]
    directory: Option<PathBuf>,
    /// The run's or step's private directory, absolute and outside the
    /// checkout. The log goes to `checks/<k>` in it.
    #[arg(long)]
    tmpdir: PathBuf,
    /// Stop the check after so many seconds.
    #[arg(long, default_value_t = 3600, value_parser = clap::value_parser!(u64).range(1..))]
    timeout_s: u64,
    /// The caller's name for this one launch, new in the private directory:
    /// `checks find` tells its record from every other by it.
    #[arg(long, value_parser = launch_name)]
    launch: Option<String>,
    /// The check may take long: it starts when the machine has room, in the order in
    /// which such checks came, whichever session they are of. Without room it waits, or
    /// is left to CI where its entry in `--demanded` names the repository's word for that.
    #[arg(long)]
    long: bool,
    /// Wait at most so many seconds for the turn of a `--long` check, and start nothing
    /// when it has none by then. 0 doesn't wait.
    #[arg(long, default_value_t = 3600, requires = "long")]
    wait_s: u64,
    /// Run nothing when this very check passed already on the same tree of a
    /// commit, with the same tools, in the same private directory.
    #[arg(long)]
    once: bool,
    /// The list of demanded checks, as `checks owed` takes it. A check of another
    /// program runs only when it is in the list and the line that its rule names
    /// holds its words where the default branch has accepted them.
    #[arg(long)]
    demanded: Option<PathBuf>,
    /// The check's words: cargo test, clippy, check, build or fmt --check,
    /// pre-commit run, agent-lint or make <target>, with their arguments, or
    /// those of a check in the list of `--demanded`.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    check: Vec<String>,
}

/// Arguments of `checks show`.
#[derive(Args, Debug)]
pub struct ShowArguments {
    /// The directory the answer names after `log`.
    #[arg(long)]
    check: PathBuf,
    /// The first line to print.
    #[arg(long, default_value_t = 1)]
    from: u64,
}

fn launch_name(name: &str) -> Result<String, String> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte);
    if (1..=64).contains(&name.len()) && name.bytes().all(plain) {
        Ok(name.to_owned())
    } else {
        Err("a launch's name has 1 to 64 letters, digits, `_`, `-` and `.`".to_owned())
    }
}

pub fn emit(text: &str) -> bool {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .is_ok()
}

/// Why a check was not started, and the status that says so.
#[derive(Debug)]
pub struct Refusal {
    pub exit: u8,
    pub why: String,
}

impl From<String> for Refusal {
    fn from(why: String) -> Self {
        Self {
            exit: EXIT_REFUSED,
            why,
        }
    }
}

/// `why` as a caller may read it: redacted, on one line and short.
pub fn told(why: &str) -> String {
    redact(why, false).map_or_else(
        |_| "the reason holds a secret".to_owned(),
        |(why, _)| one_line(redact_secrets(&why).text(), 1_000),
    )
}

/// `checks run`.
pub fn run(arguments: &RunArguments) -> ExitCode {
    match answer(arguments) {
        Err(refusal) => {
            let word = match refusal.exit {
                EXIT_UNSUPPORTED => "unsupported",
                EXIT_NO_TURN => "no turn",
                _ => "refused",
            };
            eprintln!(
                "checks run: {word}, nothing was started: {}",
                told(&refusal.why)
            );
            ExitCode::from(refusal.exit)
        }
        Ok((answer, exit)) => {
            // An answer nobody can read is no pass.
            let exit = if emit(&answer) { exit } else { exit.max(1) };
            ExitCode::from(exit)
        }
    }
}

/// The answer and exit status of `checks run`, or why it refuses.
pub fn answer(arguments: &RunArguments) -> Result<(String, u8), Refusal> {
    let room = (arguments.long)
        .then(Room::of_this_user)
        .transpose()
        .map_err(unsupported)?;
    answer_in(arguments, room.as_ref())
}

/// [`answer`], with the room that a long check asks for its place.
fn answer_in(arguments: &RunArguments, room: Option<&Room>) -> Result<(String, u8), Refusal> {
    let place = match room {
        Some(room) => match turn_of(arguments, room)? {
            Next::Runs(place, noted) => Some((place, noted)),
            Next::Repeats => None,
            Next::Left(answer) => return Ok(answer),
        },
        None => None,
    };
    let prepared = prepare(arguments)?;
    if arguments.once
        && let Some(answer) = prepared.repeat()
    {
        return Ok(answer);
    }
    let answer = prepared.run(&redact);
    drop(place);
    Ok(answer)
}

/// How a long check goes on.
enum Next {
    /// In this place, held while the check runs, as its note is.
    Runs(File, Option<lasting::Noted>),
    /// It has a result already, which `--once` repeats without a place.
    Repeats,
    /// CI judges it: the answer.
    Left((String, u8)),
}

fn turn_of(arguments: &RunArguments, room: &Room) -> Result<Next, Refusal> {
    let (_, place) = checked(arguments)?;
    let start = place.start(arguments.check.clone(), None);
    let launches = recorded(&place.checks)?;
    if arguments.once && earlier_pass(&start, &launches).is_some() {
        return Ok(Next::Repeats);
    }
    let left_to = match &arguments.demanded {
        Some(list) => demanding::left_by(&place, &arguments.check, list).map_err(unsupported)?,
        None => None,
    };
    let left_to = left_to.filter(|_| may_be_left(&start, &launches));
    let noted = lasting::note(&place, &arguments.tmpdir);
    let within = Duration::from_secs(arguments.wait_s);
    let tell = |why: &str| {
        eprintln!(
            "checks run: waits up to {} s for its turn: {}",
            arguments.wait_s,
            told(why)
        );
    };
    match (room.turn(within, left_to.is_some(), tell), left_to) {
        (Turn::Now(place), _) => Ok(Next::Runs(place, noted)),
        (Turn::Left(why), Some(check)) => leave(arguments, &place, check, &why).map(Next::Left),
        (Turn::Left(why) | Turn::Over(why), _) => Err(Refusal {
            exit: EXIT_NO_TURN,
            why,
        }),
    }
}

/// Record that the check isn't run, since the CI check `by` judges it.
fn leave(
    arguments: &RunArguments,
    place: &Place,
    by: String,
    why: &str,
) -> Result<(String, u8), Refusal> {
    let start = place.start(arguments.check.clone(), arguments.launch.clone());
    let (directory, _lock) = reserve(&place.checks, &start)?;
    let why = format!("the CI check `{by}` judges it, since {why}");
    let record = CheckRecord {
        start,
        seconds: 0,
        end: CheckEnd::NotStarted(why.clone()),
        verdict: Verdict::LeftToCi,
        why,
        exit: EXIT_LEFT_TO_CI,
        log_complete: false,
        stdout_bytes: 0,
        stderr_bytes: 0,
        tests: None,
        hooks: None,
        warnings: 0,
        held: false,
        vouchable: false,
        repeats: None,
        left_to: Some(by),
    };
    let name = directory.display().to_string();
    write_json(&directory, RESULT_FILE, &record).map_err(|error| format!("{name}: {error}"))?;
    let answer = render(&record, &Reading::default(), &name, None);
    Ok((answer, record.exit))
}

/// What the check recorded in `directory` is and how it ended, then its
/// redacted lines from `from` on.
pub fn page_of(directory: &Path, from: u64) -> Result<String, String> {
    let name = directory.display().to_string();
    let state = state_of(directory)?;
    let about = about(&state, &name);
    if matches!(state, CheckState::Running(_)) {
        return Ok(about + "not shown: all of the output, which is still being written\n");
    }
    match open_view(directory) {
        Ok(view) => page(&view, from, &about, &name).map_err(|error| error.to_string()),
        Err(_) => Ok(about + "not shown: all of the output, which has no redacted form\n"),
    }
}

/// What the files of the check in `directory` tell of it. Changes nothing.
pub fn state_of(directory: &Path) -> Result<CheckState, String> {
    let failed = |error: io::Error| format!("{}: {error}", directory.display());
    let real = check_directory(directory).map_err(failed)?;
    if let Some(record) = result_of(&real).map_err(failed)? {
        return Ok(CheckState::Ended(Box::new(record)));
    }
    let start = start_of(&real)
        .map_err(|error| format!("{} tells of no check: {error}", directory.display()))?;
    // While this is held no check starts, so none takes this look for a run.
    let starting = open_file(&real.with_file_name(LOCK_FILE)).map_err(failed)?;
    starting.lock().map_err(failed)?;
    let lock = open_file(&real.join(LOCK_FILE)).map_err(failed)?;
    let free = lock.try_lock().is_ok();
    // It may have ended since the first look.
    Ok(match result_of(&real).map_err(failed)? {
        Some(record) => CheckState::Ended(Box::new(record)),
        None if free => CheckState::Unfinished(start),
        None => CheckState::Running(start),
    })
}

pub fn result_of(directory: &Path) -> io::Result<Option<CheckRecord>> {
    match open_file(&directory.join(RESULT_FILE)) {
        Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The real path of `directory`, which has to be a check's.
pub fn check_directory(directory: &Path) -> io::Result<PathBuf> {
    let real = directory.canonicalize()?;
    if real.parent().and_then(Path::file_name) == Some("checks".as_ref()) {
        Ok(real)
    } else {
        Err(io::Error::other("it is no check's directory"))
    }
}

/// `checks show`.
pub fn show(arguments: &ShowArguments) -> ExitCode {
    match page_of(&arguments.check, arguments.from) {
        Ok(text) if emit(&text) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("checks show: {}", told(&error));
            ExitCode::FAILURE
        }
    }
}

fn create_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub fn open_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("no regular file"))
    }
}

/// Write `value` whole or not at all. A failure leaves nothing behind that a
/// later write could meet.
pub fn write_json(directory: &Path, name: &str, value: &impl serde::Serialize) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(directory)?; // lint-tempfile-dir: ok the check's own private directory
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    flush(file.as_file())?;
    file.persist(directory.join(name))?;
    Ok(())
}

/// A check about to run: its record's directory made and locked.
#[derive(Debug)]
struct Prepared {
    command: CheckCommand,
    start: CheckStart,
    /// Where the check runs, which `start` holds only as text.
    place: Place,
    directory: PathBuf,
    timeout: Duration,
    /// Whether the epic's run whose step asks is urgent, if one asks.
    is_urgent: Option<bool>,
    /// Held by this process and, being inherited, by the check and what it
    /// starts, so that the lock outlives a larch that was killed.
    _lock: File,
}

pub fn canonical_directory(path: &Path, name: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("{name} {} is not absolute", path.display()));
    }
    let real = path
        .canonicalize()
        .map_err(|error| format!("{name} {}: {error}", path.display()))?;
    if real.is_dir() {
        Ok(real)
    } else {
        Err(format!("{name} {} is no directory", path.display()))
    }
}

/// What the arguments ask for, held against the forms and places a check may
/// have. Nothing is written yet.
struct Asked {
    /// Or why larch doesn't know the check, which `--demanded` then may name.
    command: Result<CheckCommand, String>,
    start: CheckStart,
    place: Place,
}

/// A checkout, a directory in it and a private directory outside it.
#[derive(Debug)]
pub struct Place {
    pub repository: GixRepository,
    pub repo_root: PathBuf,
    working_directory: PathBuf,
    /// Where the records are.
    pub checks: PathBuf,
}

impl Place {
    /// What a check of `words` starts as here and now.
    pub fn start(&self, words: Vec<String>, launch: Option<String>) -> CheckStart {
        let mut start = self.plain_start(words, launch);
        start.subject = self.subject(&start.command);
        start
    }

    /// The same without a look at the checkout's files.
    fn plain_start(&self, words: Vec<String>, launch: Option<String>) -> CheckStart {
        CheckStart {
            schema_version: CHECK_SCHEMA_VERSION,
            command: words,
            repo_root: self.repo_root.display().to_string(),
            working_directory: self.working_directory.display().to_string(),
            head: self.head(),
            started_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            launch,
            subject: None,
            by_hand: false,
        }
    }

    fn head(&self) -> String {
        subject::head_of(&self.repository).map_or_else(|| "-".to_owned(), |head| head.to_hex())
    }

    /// The commit up to which the default branch of `origin` accepted what
    /// `commit` holds, or `None` where no branch of it is known.
    pub fn accepted_base(&self, commit: &ObjectId) -> Result<Option<ObjectId>, String> {
        accepted_base(&self.repository, commit)
            .map_err(|why| format!("what the default branch accepted can't be told: {why}"))
    }

    /// The text of `file` at `commit`, if it has one.
    pub fn text_at(&self, commit: &ObjectId, file: &str) -> Result<Option<String>, String> {
        self.repository
            .blob_at_commit(commit, &GitPath::new(file))
            .map(|bytes| bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
            .map_err(|_| format!("{file} at {} can't be read", commit.to_hex()))
    }

    pub fn at_top(&self) -> bool {
        self.working_directory == self.repo_root
    }

    pub fn tree_of(&self, commit: &ObjectId) -> Option<String> {
        subject::tree_of(&self.repository, commit)
    }

    /// What a check of `words` here looks at now.
    fn subject(&self, words: &[String]) -> Option<Subject> {
        let directory = self.working_directory.strip_prefix(&self.repo_root).ok()?;
        subject::live(&self.repository, &self.repo_root, directory, words)
    }

    /// What a check of `words` in `directory` looks at on `commit`.
    pub fn subject_on(
        &self,
        commit: &ObjectId,
        directory: &Path,
        words: &[String],
    ) -> Result<Subject, String> {
        subject::of_commit(&self.repository, commit, &self.repo_root, directory, words)
    }

    /// Where in the checkout the check runs, empty for its top.
    fn directory(&self) -> &Path {
        (self.working_directory.strip_prefix(&self.repo_root)).unwrap_or_else(|_| Path::new(""))
    }

    /// The CI check that may judge `demand` for `commit`, by the repository's word.
    ///
    /// # Errors
    /// When the word can't be read, or doesn't say so.
    pub fn leaves(&self, commit: &ObjectId, demand: &Demand) -> Result<Option<String>, String> {
        demanding::left_to(self, commit, demand)?
    }

    /// Whether `checks run` starts the check of `demand` for `commit`, one of
    /// another program by its rule.
    ///
    /// # Errors
    /// When the rule can't be read, so that nobody can tell.
    pub fn runs(&self, commit: &ObjectId, demand: &Demand) -> Result<bool, String> {
        demanding::by_rule(self, commit, demand).map(|command| command.is_ok())
    }
}

/// Whether `checks run --demanded <list>` starts the check of `demand`.
///
/// # Errors
/// Why it would refuse.
pub fn starts(repo_root: &Path, tmpdir: &Path, demand: &Demand, list: &Path) -> Result<(), String> {
    let directory = (!demand.directory.is_empty()).then(|| Path::new(&demand.directory));
    let place = asked_place(repo_root, directory, tmpdir)?;
    match CheckCommand::parse_in(&demand.words, place.at_top()) {
        Err(_) if !CheckProgram::is_known(&demand.words[0]) => {
            demanding::command(&place, &demand.words, list)
        }
        command => command,
    }
    .map(|_| ())
}

pub fn asked_place(
    repo_root: &Path,
    directory: Option<&Path>,
    tmpdir: &Path,
) -> Result<Place, String> {
    let repo_root = canonical_directory(repo_root, "--repo-root")?;
    let repository = GixRepository::discover(&repo_root)
        .ok()
        .filter(|repository| {
            repository
                .location()
                .work_dir
                .and_then(|top| {
                    Path::new(OsStr::from_bytes(top.as_bytes()))
                        .canonicalize()
                        .ok()
                })
                .is_some_and(|top| top == repo_root)
        })
        .ok_or_else(|| {
            format!(
                "--repo-root {} is not the top of a Git checkout",
                repo_root.display()
            )
        })?;
    let working_directory = match directory {
        None => repo_root.clone(),
        Some(directory) => canonical_directory(&repo_root.join(directory), "--directory")?,
    };
    if !working_directory.starts_with(&repo_root) {
        return Err("--directory is outside the checkout".to_owned());
    }
    let tmpdir = canonical_directory(tmpdir, "--tmpdir")?;
    if tmpdir.starts_with(&repo_root) {
        return Err(
            "--tmpdir is inside the checkout, whose cleanup would delete the log".to_owned(),
        );
    }
    Ok(Place {
        repository,
        repo_root,
        working_directory,
        checks: tmpdir.join("checks"),
    })
}

const fn unsupported(why: String) -> Refusal {
    Refusal {
        exit: EXIT_UNSUPPORTED,
        why,
    }
}

fn asked(arguments: &RunArguments) -> Result<Asked, Refusal> {
    let known = CheckCommand::parse(&arguments.check);
    if let (Err(why), None) = (&known, &arguments.demanded) {
        return Err(unsupported(format!(
            "{why}; one that the repository demands needs --demanded with its list"
        )));
    }
    let place = asked_place(
        &arguments.repo_root,
        arguments.directory.as_deref(),
        &arguments.tmpdir,
    )?;
    let command = match known {
        Ok(_) => Ok(CheckCommand::parse_in(&arguments.check, place.at_top()).map_err(unsupported)?),
        Err(why) => Err(why),
    };
    let start = place.plain_start(arguments.check.clone(), arguments.launch.clone());
    Ok(Asked {
        command,
        start,
        place,
    })
}

/// The check, when larch starts it, and its place.
fn checked(arguments: &RunArguments) -> Result<(CheckCommand, Place), Refusal> {
    let Asked { command, place, .. } = asked(arguments)?;
    let command = match (command, &arguments.demanded) {
        // Of a check that larch knows, its own reason says more.
        (Err(why), Some(_)) if CheckProgram::is_known(&arguments.check[0]) => Err(why),
        (Err(_), Some(list)) => demanding::command(&place, &arguments.check, list),
        (command, _) => command,
    }
    .map_err(unsupported)?;
    Ok((command, place))
}

fn prepare(arguments: &RunArguments) -> Result<Prepared, Refusal> {
    let (command, place) = checked(arguments)?;
    let start = place.start(arguments.check.clone(), arguments.launch.clone());
    let (directory, lock) = reserve(&place.checks, &start)?;
    Ok(Prepared {
        command,
        start,
        directory,
        timeout: Duration::from_secs(arguments.timeout_s),
        is_urgent: place.checks.parent().and_then(step_urgency),
        place,
        _lock: lock,
    })
}

/// Make the check's directory, the first free number, once no equal check is
/// under way.
pub fn reserve(checks: &Path, start: &CheckStart) -> Result<(PathBuf, File), String> {
    let failed = |error: io::Error| format!("{}: {error}", checks.display());
    match fs::DirBuilder::new().mode(0o700).create(checks) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(failed(error)),
        _ => {}
    }
    if !fs::symlink_metadata(checks).map_err(failed)?.is_dir() {
        return Err(format!("{} is no directory", checks.display()));
    }
    // One start at a time, so that two equal ones can't both find none.
    let starting = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(OFlag::O_NOFOLLOW.bits())
        .open(checks.join(LOCK_FILE))
        .map_err(failed)?;
    starting.lock().map_err(failed)?;
    let mut next = 1;
    for (number, directory) in numbered(checks).map_err(failed)? {
        next = next.max(number + 1);
        settle_unfinished(&directory, start)?;
        // An unreadable start is no obstacle once nothing runs there.
        let earlier = start_of(&directory).ok().and_then(|start| start.launch);
        if start.launch.is_some() && start.launch == earlier {
            return Err(format!(
                "this launch has a record already ({}); read that one, and give a new launch a new name",
                directory.display()
            ));
        }
    }
    let directory = checks.join(next.to_string());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .map_err(failed)?;
    let lock = create_file(&directory.join(LOCK_FILE)).map_err(failed)?;
    lock.try_lock()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    fcntl(&lock, FcntlArg::F_SETFD(FdFlag::empty()))
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    write_json(&directory, START_FILE, start).map_err(failed)?;
    Ok((directory, lock))
}

/// The numbered directories in `checks`, by their numbers.
fn numbered(checks: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(checks)? {
        let entry = entry?;
        if let Some(number) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u64>().ok())
        {
            found.push((number, entry.path()));
        }
    }
    found.sort_unstable();
    Ok(found)
}

pub fn start_of(directory: &Path) -> io::Result<CheckStart> {
    open_file(&directory.join(START_FILE)).and_then(|file| Ok(serde_json::from_reader(file)?))
}

/// A check that started and has no result either still runs, and then an equal
/// one is refused, or was lost with the larch that ran it, and gets a result
/// that says so.
fn settle_unfinished(directory: &Path, start: &CheckStart) -> Result<(), String> {
    if fs::symlink_metadata(directory.join(RESULT_FILE)).is_ok() {
        return Ok(());
    }
    let lock = match open_file(&directory.join(LOCK_FILE)) {
        Ok(lock) => lock,
        // The lock comes before the check, so none was started here.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: its lock: {error}", directory.display())),
    };
    settle_with(&lock, directory, start)
}

/// [`settle_unfinished`] with the check's own lock open.
fn settle_with(lock: &File, directory: &Path, start: &CheckStart) -> Result<(), String> {
    let free = lock.try_lock().is_ok();
    // The check may have ended since the look before its lock was tried.
    if fs::symlink_metadata(directory.join(RESULT_FILE)).is_ok() {
        return Ok(());
    }
    let earlier = match start_of(directory) {
        Ok(earlier) => earlier,
        // Nothing runs there, and there is no start to give a result to.
        Err(_) if free => return Ok(()),
        Err(error) => {
            return Err(format!(
                "a check still runs ({}) and what it is can't be read: {error}",
                directory.display()
            ));
        }
    };
    if !free {
        if earlier.is_same_check(start) {
            return Err(format!(
                "the same check still runs ({}); wait for its result",
                directory.display()
            ));
        }
        return Ok(());
    }
    let size = |name: &str| fs::metadata(directory.join(name)).map_or(0, |data| data.len());
    let why = "larch was ended while the check ran";
    let (verdict, why, exit) = judge(
        &CheckEnd::Lost(why.to_owned()),
        &Reading::default(),
        None,
        Some("it stops where larch was ended"),
        None,
    );
    let record = CheckRecord {
        start: earlier,
        seconds: 0,
        end: CheckEnd::Lost("larch was ended while the check ran".to_owned()),
        verdict,
        why,
        exit,
        log_complete: false,
        stdout_bytes: size(STDOUT_FILE),
        stderr_bytes: size(STDERR_FILE),
        tests: None,
        hooks: None,
        warnings: 0,
        held: false,
        vouchable: false,
        repeats: None,
        left_to: None,
    };
    write_json(directory, RESULT_FILE, &record)
        .map_err(|error| format!("{}: {error}", directory.display()))
}

/// What a log took, told by its writer.
#[derive(Clone, Debug, Default)]
struct Written {
    bytes: u64,
    failure: Option<String>,
}

/// One stream's raw log. It counts what it wrote and keeps its first failure.
struct LogSink<W> {
    file: W,
    written: Arc<Mutex<Written>>,
}

impl<W> LogSink<W> {
    fn note<T>(&self, result: io::Result<T>, bytes: impl FnOnce(&T) -> usize) -> io::Result<T> {
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        match &result {
            Ok(value) => written.bytes += bytes(value) as u64,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                written.failure.get_or_insert_with(|| error.to_string());
            }
        }
        drop(written);
        result
    }
}

impl<W: Write> Write for LogSink<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let result = self.file.write(bytes);
        self.note(result, |count| *count)
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.file.flush();
        self.note(result, |()| 0)
    }
}

/// A redactor of one line that carries whether a private key is open.
type Redact = dyn Fn(&str, bool) -> Result<(String, bool), String>;

pub fn redact(line: &str, in_key: bool) -> Result<(String, bool), String> {
    let redacted = redact_output_line(line, in_key);
    // A changed line must hold nothing more to redact, and no line a key's mark.
    if private_key_line(redacted.text()).is_some()
        || (redacted.text() != line
            && redact_secrets_streaming(redacted.text(), false).text() != redacted.text())
    {
        return Err("a line still holds a secret after its redaction".to_owned());
    }
    Ok((redacted.text().to_owned(), redacted.in_pem()))
}

/// How a check ended, as its runner tells it.
#[derive(Debug, Eq, PartialEq)]
struct Ended {
    end: CheckEnd,
    /// Why its output is not whole, if so.
    gap: Option<String>,
    /// For a check that gave a failing status of its own while larch stopped it:
    /// that status after a time limit, why larch stopped it after a signal.
    stopped: Option<String>,
}

/// How the runner says that a child ended.
type ChildEnd = Result<ProcessOutput, ProcessError>;

fn end_of(result: ChildEnd) -> Ended {
    let cut = |output: &ProcessOutput| {
        (output.stdout_truncated() || output.stderr_truncated())
            .then(|| "the output was cut off".to_owned())
    };
    let error = match result {
        Ok(output) => {
            return Ended {
                end: output
                    .status()
                    .code()
                    .map_or(CheckEnd::Signal, CheckEnd::Exited),
                gap: cut(&output),
                stopped: None,
            };
        }
        Err(error) => error,
    };
    let why = error.message().to_owned();
    let cancelled = error.kind() == ProcessErrorKind::Cancelled;
    let output = error.output();
    let gap = output.map_or_else(|| Some("the output was cut off".to_owned()), cut);
    match output.and_then(|output| output.status().code()) {
        // Larch found the check unfinished at its limit and began to stop it. That
        // is its end, whatever status it gives from then on: `make` dies of the
        // TERM or, when its recipe goes first, exits 2, by chance.
        code if error.kind() == ProcessErrorKind::TimedOut => {
            return Ended {
                end: CheckEnd::TimedOut,
                gap,
                stopped: code
                    .filter(|code| *code != 0)
                    .map(|code| format!("the check exited {code} during the stop")),
            };
        }
        // The check ended by itself, and only its output was lost.
        Some(code) if !cancelled => {
            return Ended {
                end: CheckEnd::Exited(code),
                gap: Some(why),
                stopped: None,
            };
        }
        Some(code) if code != 0 => {
            return Ended {
                end: CheckEnd::Exited(code),
                gap,
                stopped: Some(why),
            };
        }
        _ => {}
    }
    if error.never_started() && error.kind() == ProcessErrorKind::Spawn {
        return Ended {
            end: CheckEnd::NotStarted(why),
            gap: None,
            stopped: None,
        };
    }
    Ended {
        end: match error.kind() {
            ProcessErrorKind::Cancelled => CheckEnd::Cancelled,
            _ => CheckEnd::Lost(why),
        },
        gap,
        stopped: None,
    }
}

impl Prepared {
    /// Count on an earlier pass of this check on this tree, if there is one: its
    /// result stands for this launch too, and nothing runs. Whatever keeps larch
    /// from telling that is no reason to refuse: then the check runs.
    fn repeat(&self) -> Option<(String, u8)> {
        let mut launches = recorded(&self.place.checks).ok()?;
        let own = self.directory.display().to_string();
        launches.retain(|launch| launch.directory != own);
        let (passed, first) = earlier_pass(&self.start, &launches)?;
        let record = CheckRecord {
            start: self.start.clone(),
            repeats: Some(first.to_owned()),
            ..passed.clone()
        };
        write_json(&self.directory, RESULT_FILE, &record).ok()?;
        Some((
            render(&record, &Reading::default(), &own, None),
            record.exit,
        ))
    }

    fn run(&self, redact: &Redact) -> (String, u8) {
        let clock = Instant::now();
        // Held to the end: a signal then waits until the result is written.
        let scope = ShutdownScope::enter();
        let written = [
            Arc::new(Mutex::new(Written::default())),
            Arc::new(Mutex::new(Written::default())),
        ];
        let ended = match self.start_child(&scope, &written) {
            Ok(result) => end_of(result),
            Err(why) => Ended {
                end: CheckEnd::NotStarted(why),
                gap: None,
                stopped: None,
            },
        };
        // Before the logs are read, which may take longer than a signal waits:
        // the check's own failure stays the end of the command.
        if let Some(status) = ended.end.failing_status() {
            keep_exit_code(status);
        }
        let [stdout, stderr] = written.map(|written| {
            written
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        });
        self.conclude(ended, [stdout, stderr], clock, &scope, redact)
    }

    /// Judge the ended check, record it and answer.
    fn conclude(
        &self,
        Ended { end, gap, stopped }: Ended,
        [stdout, stderr]: [Written; 2],
        clock: Instant,
        scope: &ShutdownScope,
        redact: &Redact,
    ) -> (String, u8) {
        let log = log_gap(
            &self.directory,
            gap,
            &[(STDOUT_FILE, &stdout), (STDERR_FILE, &stderr)],
        );
        let (reading, view) = match self.redacted(redact) {
            Ok((reading, view)) => (reading, Ok(view)),
            Err(why) => (Reading::default(), Err(why)),
        };
        // A signal that came after the check's end makes this no pass either.
        let log = log.or_else(|| {
            (matches!(end, CheckEnd::Exited(0)) && scope.cancellation().is_cancelled())
                .then(|| "larch was stopped before it had read the output".to_owned())
        });
        let (verdict, why, exit) = judge(
            &end,
            &reading,
            stopped.as_deref(),
            log.as_deref(),
            view.as_ref().err().map(String::as_str),
        );
        let why = match (verdict, self.command.program()) {
            (Verdict::Failed, CheckProgram::Demanded(_)) => {
                [why, ran_without(crate::child_credentials::caller_names())]
                    .join("; ")
                    .trim_matches([';', ' '])
                    .to_owned()
            }
            _ => why,
        };
        // Without a failure of the check's own, a signal to larch gives its status.
        let exit = end
            .failing_status()
            .or_else(shutdown_exit_code)
            .unwrap_or(exit);
        let mut record = CheckRecord {
            start: self.start.clone(),
            seconds: clock.elapsed().as_secs(),
            end,
            verdict,
            why,
            exit,
            log_complete: log.is_none(),
            stdout_bytes: stdout.bytes,
            stderr_bytes: stderr.bytes,
            tests: reading.tests,
            hooks: reading.hooks,
            warnings: reading.warnings,
            held: self.start.subject.is_some()
                && self.start.subject == self.place.subject(&self.start.command),
            vouchable: reading.may_be_vouched(),
            repeats: None,
            left_to: None,
        };
        if let Err(error) = write_json(&self.directory, RESULT_FILE, &record) {
            let why = format!("the result could not be recorded: {error}");
            if record.exit == 0 {
                record.verdict = Verdict::Incomplete;
                record.exit = EXIT_UNPROVEN;
            }
            record.why = [record.why, why]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
        }
        let answer = render(
            &record,
            &reading,
            &self.directory.display().to_string(),
            view.as_ref().ok().map(|view| view as &dyn LineSource),
        );
        (answer, record.exit)
    }

    fn start_child(
        &self,
        scope: &ShutdownScope,
        written: &[Arc<Mutex<Written>>; 2],
    ) -> Result<ChildEnd, String> {
        let sink = |name: &str, written: &Arc<Mutex<Written>>| {
            create_file(&self.directory.join(name))
                .map(|file| {
                    Box::new(LogSink {
                        file,
                        written: Arc::clone(written),
                    }) as Box<dyn Write + Send>
                })
                .map_err(|error| format!("cannot create the log {name}: {error}"))
        };
        let sinks = ProcessSinks {
            stdout: sink(STDOUT_FILE, &written[0])?,
            stderr: sink(STDERR_FILE, &written[1])?,
        };
        let mut request = ProcessRequest::new(
            ExternalProgram::Check(self.command.program().clone()),
            &self.command.words()[1..],
            self.place.working_directory.clone(),
            self.timeout,
            SHUTDOWN_GRACE,
            // The sinks take every byte; nothing is captured in memory.
            NonZeroUsize::MIN,
        )
        .map_err(|error| error.to_string())?
        .with_group_reaped_on_exit();
        for key in CALLER_ENVIRONMENT {
            if let Some(value) = std::env::var_os(key.name()) {
                request = request.with_environment(key, value);
            }
        }
        // An epic's run answers for itself, whatever this process was given.
        if let Some(is_urgent) = self.is_urgent {
            let value = if is_urgent { "1" } else { "" };
            request = request.with_environment(ChildEnvironment::Asap, value);
        }
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let runner = programs();
        Ok(runtime.block_on(runner.run_with_sinks(request, scope.cancellation(), sinks)))
    }

    /// Write the redacted view of both logs and read it. A failure leaves no
    /// view behind.
    fn redacted(&self, redact: &Redact) -> Result<(Reading, View), String> {
        let path = self.directory.join(VIEW_FILE);
        self.write_view(&path, redact).inspect_err(|_| {
            let _ = fs::remove_file(&path);
        })
    }

    fn write_view(&self, path: &Path, redact: &Redact) -> Result<(Reading, View), String> {
        let failed = |error: io::Error| error.to_string();
        let mut view = ViewWriter {
            file: BufWriter::new(create_file(path).map_err(failed)?),
            reader: Reader::new(&self.command),
            shape: Shape::default(),
        };
        for (name, stream) in [(STDOUT_FILE, Stream::Stdout), (STDERR_FILE, Stream::Stderr)] {
            if stream == Stream::Stderr {
                view.shape.stdout_lines = view.shape.lines;
            }
            let log = match open_file(&self.directory.join(name)) {
                Ok(log) => log,
                // `log_gap` tells of a missing log.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{name}: {error}")),
            };
            let mut log = BufReader::new(log);
            let mut in_key = false;
            // The lines a private key takes, left out since the last one shown.
            let mut left_out = 0;
            while let Some(line) = next_line(&mut log).map_err(failed)? {
                let (line, open) = redact(&line, in_key)?;
                let gone = in_key && line.is_empty();
                in_key = open;
                if gone {
                    left_out += 1;
                    if open {
                        continue;
                    }
                }
                if left_out > 0 {
                    view.left_out(left_out, false).map_err(failed)?;
                    left_out = 0;
                }
                if !gone {
                    view.line(stream, &line).map_err(failed)?;
                }
            }
            if in_key {
                view.left_out(left_out, true).map_err(failed)?;
            }
        }
        let ViewWriter {
            file,
            reader,
            shape,
        } = view;
        flush(&file.into_inner().map_err(|error| error.to_string())?).map_err(failed)?;
        fs::write(
            self.directory.join("redacted.shape"),
            shape.stdout_lines.to_string(),
        )
        .map_err(failed)?;
        let view = View {
            file: open_file(path).map_err(failed)?,
            shape,
        };
        Ok((reader.finish(), view))
    }
}

/// Writes the redacted view and has it read at once.
struct ViewWriter {
    file: BufWriter<File>,
    reader: Reader,
    shape: Shape,
}

impl ViewWriter {
    fn line(&mut self, stream: Stream, line: &str) -> io::Result<()> {
        let (first, before) = (self.shape.lines + 1, self.shape.bytes);
        for part in parts(line) {
            self.shape.add(part);
            writeln!(self.file, "{part}")?;
        }
        let bytes = usize::try_from(self.shape.bytes - before).unwrap_or(usize::MAX);
        self.reader
            .line(stream, line, first, self.shape.lines, bytes);
        Ok(())
    }

    /// Say in the view that `lines` lines are left out here for a private key,
    /// `open` when the stream ended before the key did.
    fn left_out(&mut self, lines: u64, open: bool) -> io::Result<()> {
        let mut bytes = 0;
        if lines > 0 {
            let end = if open { ", which never ends" } else { "" };
            let marker = format!("[{lines} lines left out for a private key{end}]");
            bytes = marker.len() + 1;
            self.shape.add(&marker);
            writeln!(self.file, "{marker}")?;
        }
        self.reader.left_out(lines, self.shape.lines, bytes, open);
        Ok(())
    }
}

/// Which of the caller's variables `names` that a tool may need a check ran
/// without; empty when none.
fn ran_without(names: impl Iterator<Item = String>) -> String {
    let handed = |name: &String| {
        let mut all = ChildEnvironment::production().chain(CALLER_ENVIRONMENT);
        all.any(|key| key.name() == name)
    };
    let own = |name: &String| {
        ["CLAUDE", "CODEX", "LARCH"]
            .iter()
            .any(|own| name.starts_with(own))
    };
    let mut left: Vec<_> = names
        .filter(|name| OF_A_TOOL.iter().any(|end| name.ends_with(end)))
        .filter(|name| !handed(name) && !own(name) && !is_credential(name))
        .collect();
    left.sort();
    let more = left.len().saturating_sub(SHOWN_VARIABLES);
    left.truncate(SHOWN_VARIABLES);
    if left.is_empty() {
        return String::new();
    }
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!(
        "it ran without these variables that are set outside: {}{more}",
        left.join(", ")
    )
}

/// Why the raw log doesn't hold every byte, if it doesn't. `gap` is what the
/// child's runner says of it.
fn log_gap(directory: &Path, gap: Option<String>, logs: &[(&str, &Written); 2]) -> Option<String> {
    for (name, written) in logs {
        if let Some(failure) = &written.failure {
            return Some(format!("{name}: {failure}"));
        }
        let Ok(file) = open_file(&directory.join(name)) else {
            return Some(format!("{name} is missing"));
        };
        let size = flush(&file).and_then(|()| file.metadata());
        match size {
            Ok(data) if data.len() == written.bytes => {}
            Ok(data) => {
                return Some(format!(
                    "{name} holds {} of {} bytes",
                    data.len(),
                    written.bytes
                ));
            }
            Err(error) => return Some(format!("{name}: {error}")),
        }
    }
    gap
}

/// The next line of a log as plain text: no line end, no terminal escape, and
/// a replacement character for each invalid byte and control character.
fn next_line(log: &mut impl io::BufRead) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    if log
        .by_ref()
        .take(LINE_BYTES)
        .read_until(b'\n', &mut bytes)?
        == 0
    {
        return Ok(None);
    }
    let mut left_out = 0;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    } else if bytes.len() as u64 == LINE_BYTES {
        left_out = skip_line(log)?;
    }
    let mut text = plain_text(&String::from_utf8_lossy(&bytes));
    if left_out > 0 {
        let _ = write!(
            text,
            " [… {left_out} more bytes of this line only in the raw log]"
        );
    }
    Ok(Some(text))
}

fn skip_line(log: &mut impl io::BufRead) -> io::Result<usize> {
    let mut skipped = 0;
    loop {
        let buffer = log.fill_buf()?;
        let (used, ended) = buffer
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or((buffer.len(), buffer.is_empty()), |at| (at + 1, true));
        log.consume(used);
        skipped += used - usize::from(ended && used > 0);
        if ended {
            return Ok(skipped);
        }
    }
}

fn plain_text(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.next_if_eq(&'[').is_some() {
            // A control sequence ends with its first letter or other final byte.
            let _ = chars.find(|c| ('@'..='~').contains(c));
        } else if c.is_control() && c != '\t' {
            text.push(char::REPLACEMENT_CHARACTER);
        } else {
            text.push(c);
        }
    }
    text
}

/// `line` in pieces the view takes a line for each.
fn parts(line: &str) -> Vec<&str> {
    let mut rest = line;
    let mut parts = Vec::new();
    while rest.len() > VIEW_LINE_BYTES {
        let (part, more) = rest.split_at(rest.floor_char_boundary(VIEW_LINE_BYTES));
        parts.push(part);
        rest = more;
    }
    parts.push(rest);
    parts
}

/// The numbers of a view, and where every [`INDEX_LINES`]th line starts.
#[derive(Debug, Default)]
struct Shape {
    lines: u64,
    stdout_lines: u64,
    bytes: u64,
    index: Vec<u64>,
}

impl Shape {
    fn add(&mut self, line: &str) {
        if self.lines.is_multiple_of(INDEX_LINES) {
            self.index.push(self.bytes);
        }
        self.lines += 1;
        self.bytes += line.len() as u64 + 1;
    }
}

#[derive(Debug)]
struct View {
    file: File,
    shape: Shape,
}

impl LineSource for View {
    fn lines(&self, first: u64, last: u64) -> io::Result<Vec<String>> {
        use std::io::{Seek as _, SeekFrom};
        let entry = (first - 1) / INDEX_LINES;
        let Some(start) = usize::try_from(entry)
            .ok()
            .and_then(|entry| self.shape.index.get(entry))
        else {
            return Ok(Vec::new());
        };
        let mut file = &self.file;
        file.seek(SeekFrom::Start(*start))?;
        let skipped = usize::try_from(first - 1 - entry * INDEX_LINES).unwrap_or(usize::MAX);
        let count = usize::try_from(last + 1 - first).unwrap_or(usize::MAX);
        BufReader::new(file)
            .lines()
            .skip(skipped)
            .take(count)
            .collect()
    }

    fn stdout_lines(&self) -> u64 {
        self.shape.stdout_lines
    }

    fn total_lines(&self) -> u64 {
        self.shape.lines
    }

    fn total_bytes(&self) -> u64 {
        self.shape.bytes
    }
}

/// The last `most` lines of each stream that `checks run` kept in `directory`, without
/// secrets; `None` when it kept nothing there, as of a run by hand.
pub fn output_end(directory: &Path, most: u64) -> io::Result<Option<Output>> {
    let file = directory.join(VIEW_FILE);
    if !file.try_exists()? {
        return Ok(None);
    }
    let view = open_view(directory)?;
    let (border, end) = (view.stdout_lines(), view.total_lines());
    let tail = |name, from: u64, to: u64| -> io::Result<Tail> {
        let first = to.saturating_sub(most).max(from);
        let lines = if first == to {
            Vec::new()
        } else {
            view.lines(first + 1, to)?
        };
        Ok(Tail {
            name,
            left_out: first - from,
            lines,
        })
    };
    Ok(Some(Output {
        file: file.display().to_string(),
        streams: vec![
            tail("standard output", 0, border)?,
            tail("standard error", border, end)?,
        ],
    }))
}

/// Open the view an earlier `checks run` finished in `directory`.
fn open_view(directory: &Path) -> io::Result<View> {
    let real = check_directory(directory)?;
    let border = io::read_to_string(open_file(&real.join("redacted.shape"))?)?;
    let file = open_file(&real.join(VIEW_FILE))?;
    let mut shape = Shape {
        stdout_lines: border.parse().map_err(io::Error::other)?,
        ..Shape::default()
    };
    for line in BufReader::new(&file).lines() {
        shape.add(&line?);
    }
    if shape.stdout_lines > shape.lines {
        return Err(io::Error::other(format!(
            "{VIEW_FILE} has {} lines, and {} were written of standard output alone",
            shape.lines, shape.stdout_lines
        )));
    }
    Ok(View { file, shape })
}

#[cfg(test)]
mod tests;
