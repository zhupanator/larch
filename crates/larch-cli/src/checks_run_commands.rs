//! `checks run` and `checks show` (#10053): one supported check for an agent,
//! with its real exit status, its whole log and a short answer.
//!
//! What the words of a check may be, what its output proves and how the answer
//! reads is `larch_core::checked_run`'s. This module owns the process, the
//! private files under `<tmpdir>/checks/<k>/` and the exit status.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, BufRead as _, BufReader, BufWriter, Read as _, Write},
    num::NonZeroUsize,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use clap::Args;
use larch_adapters::{GixRepository, ProcessSinks, TokioProcessRunner, runtime::LarchRuntime};
use larch_core::{
    ExternalProgram, Head, ProcessError, ProcessErrorKind, ProcessOutput, ProcessRequest,
    RepositoryRead as _,
    checked_run::{
        CHECK_SCHEMA_VERSION, CheckCommand, CheckEnd, CheckRecord, CheckStart, LineSource, Reader,
        Reading, Stream, Verdict, judge, page, render,
    },
    redact_secrets_streaming,
};
use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};

use crate::child_process::ShutdownScope;

/// The exit status of a refusal: nothing was started.
const EXIT_REFUSED: u8 = 2;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// Longest line read whole. The rest of a longer one stays in the raw log.
const LINE_BYTES: u64 = 1024 * 1024;
/// Longest line of the view; a longer line of output takes several.
const VIEW_LINE_BYTES: usize = 1_000;
/// The view's index holds the place of every so many lines.
const INDEX_LINES: u64 = 512;

const START_FILE: &str = "start.json";
const RESULT_FILE: &str = "result.json";
const LOCK_FILE: &str = "lock";
const STDOUT_FILE: &str = "stdout.log";
const STDERR_FILE: &str = "stderr.log";
const VIEW_FILE: &str = "redacted.log";

/// Arguments of `checks run`.
#[derive(Args, Debug)]
pub struct RunArguments {
    /// The checkout the check runs in: its top directory, absolute.
    #[arg(long)]
    repo_root: PathBuf,
    /// The run's or step's private directory, absolute and outside the
    /// checkout. The log goes to `checks/<k>` in it.
    #[arg(long)]
    tmpdir: PathBuf,
    /// Stop the check after so many seconds.
    #[arg(long, default_value_t = 3600, value_parser = clap::value_parser!(u64).range(1..))]
    timeout_s: u64,
    /// The check's words: cargo test, clippy, check, build or fmt --check,
    /// pre-commit run, agent-lint or make <target>, with their arguments.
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

fn emit(text: &str) -> bool {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
        .is_ok()
}

/// `checks run`.
pub fn run(arguments: &RunArguments) -> ExitCode {
    match answer(arguments) {
        Err(why) => {
            eprintln!("checks run: refused, nothing was started: {why}");
            ExitCode::from(EXIT_REFUSED)
        }
        Ok((answer, exit)) => {
            // An answer nobody can read is no pass.
            let exit = if emit(&answer) { exit } else { exit.max(1) };
            ExitCode::from(exit)
        }
    }
}

/// The answer and exit status of `checks run`, or why it refuses.
pub fn answer(arguments: &RunArguments) -> Result<(String, u8), String> {
    prepare(arguments).map(|prepared| prepared.run(&redact))
}

/// `checks show`.
pub fn show(arguments: &ShowArguments) -> ExitCode {
    let answer = open_view(&arguments.check).and_then(|view| {
        page(
            &view,
            arguments.from,
            &arguments.check.display().to_string(),
        )
    });
    match answer {
        Ok(text) if emit(&text) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!(
                "checks show: {} holds no redacted output: {error}",
                arguments.check.display()
            );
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

fn open_file(path: &Path) -> io::Result<File> {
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

/// Write `value` whole or not at all: under another name first.
fn write_json(directory: &Path, name: &str, value: &impl serde::Serialize) -> io::Result<()> {
    let partial = directory.join(format!("{name}.partial"));
    let mut file = create_file(&partial)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    fs::rename(&partial, directory.join(name))
}

/// A check about to run: its record's directory made and locked.
#[derive(Debug)]
struct Prepared {
    command: CheckCommand,
    start: CheckStart,
    directory: PathBuf,
    timeout: Duration,
    /// Held by this process and, being inherited, by the check and what it
    /// starts, so that the lock outlives a larch that was killed.
    _lock: File,
}

fn canonical_directory(path: &Path, name: &str) -> Result<PathBuf, String> {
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

fn prepare(arguments: &RunArguments) -> Result<Prepared, String> {
    let command = CheckCommand::parse(&arguments.check)?;
    let repo_root = canonical_directory(&arguments.repo_root, "--repo-root")?;
    if fs::symlink_metadata(repo_root.join(".git")).is_err() {
        return Err(format!(
            "--repo-root {} is not the top of a Git checkout",
            repo_root.display()
        ));
    }
    let tmpdir = canonical_directory(&arguments.tmpdir, "--tmpdir")?;
    if tmpdir.starts_with(&repo_root) {
        return Err(
            "--tmpdir is inside the checkout, whose cleanup would delete the log".to_owned(),
        );
    }
    let head = GixRepository::discover(&repo_root)
        .ok()
        .and_then(|repository| repository.head().ok())
        .and_then(|head| match head {
            Head::Symbolic { target, .. } | Head::Detached { target } => Some(target.to_hex()),
            Head::Unborn { .. } => None,
        })
        .unwrap_or_else(|| "-".to_owned());
    let start = CheckStart {
        schema_version: CHECK_SCHEMA_VERSION,
        command: command.words().to_vec(),
        repo_root: repo_root.display().to_string(),
        head,
        started_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    let (directory, lock) = reserve(&tmpdir.join("checks"), &start)?;
    Ok(Prepared {
        command,
        start,
        directory,
        timeout: Duration::from_secs(arguments.timeout_s),
        _lock: lock,
    })
}

/// Make the check's directory, the first free number, once no equal check is
/// under way.
fn reserve(checks: &Path, start: &CheckStart) -> Result<(PathBuf, File), String> {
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
    for entry in fs::read_dir(checks).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let Some(number) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u64>().ok())
        else {
            continue;
        };
        next = next.max(number + 1);
        settle_unfinished(&entry.path(), start)?;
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

/// A check that started and has no result either still runs, and then an equal
/// one is refused, or was lost with the larch that ran it, and gets a result
/// that says so.
fn settle_unfinished(directory: &Path, start: &CheckStart) -> Result<(), String> {
    if fs::symlink_metadata(directory.join(RESULT_FILE)).is_ok() {
        return Ok(());
    }
    let Some(earlier) = open_file(&directory.join(START_FILE))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, CheckStart>(file).ok())
    else {
        return Ok(());
    };
    let Ok(lock) = open_file(&directory.join(LOCK_FILE)) else {
        return Ok(());
    };
    if lock.try_lock().is_err() {
        if (&earlier.command, &earlier.repo_root) == (&start.command, &start.repo_root) {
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
        warnings: 0,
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

fn redact(line: &str, in_key: bool) -> Result<(String, bool), String> {
    let redacted = redact_secrets_streaming(line, in_key);
    // A changed line must hold nothing more to redact.
    if redacted.text() != line
        && redact_secrets_streaming(redacted.text(), false).text() != redacted.text()
    {
        return Err("a line still holds a secret after its redaction".to_owned());
    }
    Ok((redacted.text().to_owned(), redacted.in_pem()))
}

fn end_of(result: Result<ProcessOutput, ProcessError>) -> (CheckEnd, bool) {
    let whole = |output: &ProcessOutput| !output.stdout_truncated() && !output.stderr_truncated();
    match result {
        Ok(output) => (
            output
                .status()
                .code()
                .map_or(CheckEnd::Signal, CheckEnd::Exited),
            whole(&output),
        ),
        Err(error) => {
            let why = error.message().to_owned();
            let end = if error.never_started() && error.kind() == ProcessErrorKind::Spawn {
                CheckEnd::NotStarted(why)
            } else {
                match error.kind() {
                    ProcessErrorKind::TimedOut => CheckEnd::TimedOut,
                    ProcessErrorKind::Cancelled => CheckEnd::Cancelled,
                    _ => CheckEnd::Lost(why),
                }
            };
            let whole = matches!(end, CheckEnd::NotStarted(_)) || error.output().is_some_and(whole);
            (end, whole)
        }
    }
}

impl Prepared {
    fn run(&self, redact: &Redact) -> (String, u8) {
        let clock = Instant::now();
        // Held to the end: a signal then waits until the result is written.
        let scope = ShutdownScope::enter();
        let written = [
            Arc::new(Mutex::new(Written::default())),
            Arc::new(Mutex::new(Written::default())),
        ];
        let (end, whole) = match self.start_child(&scope, &written) {
            Ok(result) => end_of(result),
            Err(why) => (CheckEnd::NotStarted(why), true),
        };
        let [stdout, stderr] = written.map(|written| {
            written
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        });
        let log = log_gap(
            &self.directory,
            whole,
            &[(STDOUT_FILE, &stdout), (STDERR_FILE, &stderr)],
        );
        let (reading, view) = match self.redacted(redact) {
            Ok((reading, view)) => (reading, Ok(view)),
            Err(why) => (Reading::default(), Err(why)),
        };
        let (verdict, why, exit) = judge(
            &end,
            &reading,
            log.as_deref(),
            view.as_ref().err().map(String::as_str),
        );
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
            warnings: reading.warnings,
        };
        if let Err(error) = write_json(&self.directory, RESULT_FILE, &record) {
            let why = format!("the result could not be recorded: {error}");
            if record.exit == 0 {
                record.verdict = Verdict::Incomplete;
                record.exit = larch_core::checked_run::EXIT_UNPROVEN;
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
    ) -> Result<Result<ProcessOutput, ProcessError>, String> {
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
        let request = ProcessRequest::new(
            ExternalProgram::Check(self.command.program()),
            &self.command.words()[1..],
            PathBuf::from(&self.start.repo_root),
            self.timeout,
            SHUTDOWN_GRACE,
            // The sinks take every byte; nothing is captured in memory.
            NonZeroUsize::MIN,
        )
        .map_err(|error| error.to_string())?
        .with_group_reaped_on_exit();
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let runner = TokioProcessRunner::default();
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
        let mut file = BufWriter::new(create_file(path).map_err(failed)?);
        let mut reader = Reader::new(&self.command);
        let mut shape = Shape::default();
        for (name, stream) in [(STDOUT_FILE, Stream::Stdout), (STDERR_FILE, Stream::Stderr)] {
            if stream == Stream::Stderr {
                shape.stdout_lines = shape.lines;
            }
            let Ok(log) = open_file(&self.directory.join(name)) else {
                continue;
            };
            let mut log = BufReader::new(log);
            let mut in_key = false;
            while let Some(line) = next_line(&mut log).map_err(failed)? {
                let (line, open) = redact(&line, in_key)?;
                // The lines of a private key are gone, its mark stands for them.
                if in_key && line.is_empty() {
                    in_key = open;
                    continue;
                }
                in_key = open;
                let first = shape.lines + 1;
                let before = shape.bytes;
                for part in parts(&line) {
                    shape.add(part);
                    writeln!(file, "{part}").map_err(failed)?;
                }
                let bytes = usize::try_from(shape.bytes - before).unwrap_or(usize::MAX);
                reader.line(stream, &line, first, shape.lines, bytes);
            }
        }
        file.into_inner()
            .map_err(|error| error.to_string())?
            .sync_all()
            .map_err(failed)?;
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

/// Why the raw log doesn't hold every byte, if it doesn't.
fn log_gap(directory: &Path, whole: bool, logs: &[(&str, &Written); 2]) -> Option<String> {
    for (name, written) in logs {
        if let Some(failure) = &written.failure {
            return Some(format!("{name}: {failure}"));
        }
        let Ok(file) = open_file(&directory.join(name)) else {
            return Some(format!("{name} is missing"));
        };
        let size = file.sync_all().and_then(|()| file.metadata());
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
    (!whole).then(|| "the output was cut off".to_owned())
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

/// Open the view an earlier `checks run` finished in `directory`.
fn open_view(directory: &Path) -> io::Result<View> {
    let real = directory.canonicalize()?;
    if real.parent().and_then(Path::file_name) != Some("checks".as_ref()) {
        return Err(io::Error::other("it is no check's directory"));
    }
    let border = io::read_to_string(open_file(&real.join("redacted.shape"))?)?;
    let file = open_file(&real.join(VIEW_FILE))?;
    let mut shape = Shape {
        stdout_lines: border.parse().map_err(io::Error::other)?,
        ..Shape::default()
    };
    for line in BufReader::new(&file).lines() {
        shape.add(&line?);
    }
    Ok(View { file, shape })
}

#[cfg(test)]
mod tests;
