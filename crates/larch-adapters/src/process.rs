//! Tokio-backed execution for the closed external-process port.

#[cfg(unix)]
use crate::process_identity::{OwnedProcessTree, process_utility_request};
use crate::runtime::{Cancellation, ChildProcess, ChildWait, shutdown_child};
use crate::{
    SecureTempDir, TemporaryRoot,
    account_health::{confirm_login, is_inspection},
    accounts::{self, PreparedLaunch, PrivateRecord},
    atomic_write_utf8_in,
    filesystem::ConfinedPath,
    logging::JsonlJournal,
    open_confined_read,
};
#[cfg(unix)]
use larch_core::TerminateSignal;
use larch_core::{
    BusinessClock, ChildEnvironment, ExternalProcessRunner, ExternalProgram, HostUtilityProgram,
    JournalRecord, ProcessCancellation, ProcessError, ProcessErrorKind, ProcessEvent,
    ProcessEventKind, ProcessFuture, ProcessObserver, ProcessOutput, ProcessRequest, ProcessStatus,
    RunId, StdinHold, VendorProgram, account_vendor,
    accounts::{AccountCapability, Operator},
    env as larch_env, hex_lower,
};
use sha2::{Digest as _, Sha256};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    num::NonZeroUsize,
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::oneshot,
    task::{AbortHandle, JoinHandle},
    time,
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

impl ProcessCancellation for Cancellation {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled()
    }

    fn cancelled(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.cancelled())
    }
}

use std::future::Future;

/// Observation sink used when composition does not configure a process journal.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopProcessObserver;

impl ProcessObserver for NoopProcessObserver {
    fn observe(&self, _event: ProcessEvent) {}
}

/// Best-effort JSONL process observer. It records only closed labels and counts.
pub struct ProcessJournalObserver<Writer, Clock> {
    journal: Mutex<JsonlJournal<Writer>>,
    run_id: RunId,
    clock: Clock,
    dropped_records: AtomicUsize,
}

impl<Writer, Clock> ProcessJournalObserver<Writer, Clock>
where
    Writer: Write,
{
    /// Bind a run-scoped journal and its injected business clock.
    #[must_use]
    pub const fn new(writer: Writer, run_id: RunId, clock: Clock) -> Self {
        Self {
            journal: Mutex::new(JsonlJournal::new(writer)),
            run_id,
            clock,
            dropped_records: AtomicUsize::new(0),
        }
    }

    /// Return the number of records dropped after validation, locking, or I/O failure.
    #[must_use]
    pub fn dropped_records(&self) -> usize {
        self.dropped_records.load(Ordering::Relaxed)
    }
}

impl<Writer, Clock> ProcessObserver for ProcessJournalObserver<Writer, Clock>
where
    Writer: Write + Send,
    Clock: BusinessClock + Send + Sync,
{
    fn observe(&self, event: ProcessEvent) {
        let exit_code = event
            .exit_code()
            .map_or_else(|| "none".to_owned(), |code| code.to_string());
        let fields = [
            ("kind", event_kind(event.kind()).to_owned()),
            ("operation", event.operation().to_owned()),
            ("exit_code", exit_code),
            ("stdout_bytes", event.stdout_bytes().to_string()),
            ("stderr_bytes", event.stderr_bytes().to_string()),
        ];
        let record = JournalRecord::new(
            self.clock.now(),
            self.run_id.clone(),
            "external-process",
            fields.iter().map(|(key, value)| (*key, value.as_str())),
        );
        let written = record.ok().and_then(|record| {
            self.journal
                .lock()
                .ok()
                .and_then(|mut journal| journal.append(&record).ok())
        });
        if written.is_none() {
            self.dropped_records.fetch_add(1, Ordering::Relaxed);
        }
    }
}

const fn event_kind(kind: ProcessEventKind) -> &'static str {
    match kind {
        ProcessEventKind::Started => "started",
        ProcessEventKind::Exited => "exited",
        ProcessEventKind::Cancelled => "cancelled",
        ProcessEventKind::TimedOut => "timed-out",
        ProcessEventKind::Failed => "failed",
    }
}

/// Production process runner. The observer receives only bounded counts and closed labels.
pub struct TokioProcessRunner {
    observer: Arc<dyn ProcessObserver>,
}

/// Where [`TokioProcessRunner::run_with_sinks`] writes a child's two streams.
pub struct ProcessSinks {
    pub stdout: Box<dyn Write + Send>,
    pub stderr: Box<dyn Write + Send>,
}

/// Standard-input routing for a file-routed external process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProcessStdinRouting {
    /// Pass an immediate EOF to the child.
    Null,
    /// Keep the invoking process's standard input connected to the child.
    Inherit,
    /// Read the child's standard input from a confined regular file.
    File(ConfinedPath),
}

/// Standard-output and standard-error routing for a file-routed external process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProcessOutputRouting {
    /// Send both streams to one file, preserving their shared descriptor semantics.
    Combined(ConfinedPath),
    /// Send stdout and stderr to separate files.
    Separate {
        stdout: ConfinedPath,
        stderr: ConfinedPath,
    },
    /// Route each stream independently; an unset stream stays attached.
    Streams {
        stdout: Option<ConfinedPath>,
        stderr: Option<ConfinedPath>,
    },
    /// Leave both streams attached to the invoking process.
    Inherit,
}

/// File-descriptor routing for a process whose output must remain available while it runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessFileRouting {
    stdin: ProcessStdinRouting,
    output: ProcessOutputRouting,
}

impl ProcessFileRouting {
    /// Route combined stdout and stderr to `path` with a null standard input.
    #[must_use]
    pub const fn combined(path: ConfinedPath) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Combined(path),
        }
    }

    /// Route stdout and stderr to separate files with a null standard input.
    #[must_use]
    pub const fn separate(stdout: ConfinedPath, stderr: ConfinedPath) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Separate { stdout, stderr },
        }
    }

    /// Route each output stream independently with a null standard input.
    ///
    /// An unset stream stays attached to the invoking process, which keeps a
    /// launcher that only redirects one stream from silently swallowing the
    /// other.
    #[must_use]
    pub const fn streams(stdout: Option<ConfinedPath>, stderr: Option<ConfinedPath>) -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Streams { stdout, stderr },
        }
    }

    /// Inherit both output streams with a null standard input.
    #[must_use]
    pub const fn inherit_output() -> Self {
        Self {
            stdin: ProcessStdinRouting::Null,
            output: ProcessOutputRouting::Inherit,
        }
    }

    /// Replace the standard-input routing.
    #[must_use]
    pub fn with_stdin(mut self, stdin: ProcessStdinRouting) -> Self {
        self.stdin = stdin;
        self
    }

    /// Return the configured standard-input routing.
    #[must_use]
    pub const fn stdin(&self) -> &ProcessStdinRouting {
        &self.stdin
    }

    /// Return the configured standard-output routing.
    #[must_use]
    pub const fn output(&self) -> &ProcessOutputRouting {
        &self.output
    }
}

impl TokioProcessRunner {
    /// Bind the structured process-observation sink.
    #[must_use]
    pub fn new(observer: Arc<dyn ProcessObserver>) -> Self {
        Self { observer }
    }

    fn observe(
        &self,
        kind: ProcessEventKind,
        request: &ProcessRequest,
        output: Option<&ProcessOutput>,
    ) {
        let (exit_code, stdout_bytes, stderr_bytes) = output.map_or((None, 0, 0), |output| {
            (
                output.status().code(),
                output.stdout().len(),
                output.stderr().len(),
            )
        });
        self.observer.observe(ProcessEvent::new(
            kind,
            request.program().operation(),
            exit_code,
            stdout_bytes,
            stderr_bytes,
        ));
    }

    fn spawned(&self, child: OwnedChild) -> OwnedChild {
        if let Some(pid) = child.child.id().and_then(|pid| i32::try_from(pid).ok()) {
            self.observer.spawned(pid);
        }
        child
    }

    async fn run_owned(
        &self,
        request: ProcessRequest,
        cancellation: &dyn ProcessCancellation,
        sinks: Option<ProcessSinks>,
    ) -> Result<ProcessOutput, ProcessError> {
        if cancellation.is_cancelled() {
            self.observe(ProcessEventKind::Cancelled, &request, None);
            return Err(ProcessError::new(
                ProcessErrorKind::Cancelled,
                "external process cancelled before spawn",
                None,
            ));
        }
        let launch = self.admit(&request, cancellation).await?;
        self.run_prepared(request, &launch, cancellation, sinks)
            .await
    }

    /// Decide the child's sign-in. Every spawn of a request passes here.
    async fn admit(
        &self,
        request: &ProcessRequest,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<PreparedLaunch, ProcessError> {
        let refuse = |why: String| {
            self.observe(ProcessEventKind::Failed, request, None);
            ProcessError::new(ProcessErrorKind::Spawn, why, None)
        };
        let mut launch = accounts::prepare_launch(request).map_err(refuse)?;
        if let (Some(vendor), Some(capability), Some(executable)) =
            (launch.vendor, &launch.capability, &launch.executable)
            && let ExternalProgram::Vendor(program) = *request.program()
        {
            self.prove_store(program, vendor, capability, executable, cancellation)
                    .await
                    .map_err(|why| {
                        refuse(format!(
                            "the installed {vendor} can't be shown to keep this account's login apart: {why}; update {vendor}, then try again"
                        ))
                    })?;
        }
        if let (Some(decision), ExternalProgram::Vendor(program)) =
            (launch.decision.take(), request.program())
            && !is_inspection(request, *program)
        {
            // The question itself passes here once more, and goes no deeper.
            Box::pin(confirm_login(self, decision, *program, cancellation))
                .await
                .map_err(refuse)?;
        }
        Ok(launch)
    }

    /// Prove, for each new or updated executable, that it reads its login
    /// from the file store of the home it is given. The check runs in empty
    /// homes, reaches no service and asks no model. The version is asked each
    /// time, since a launcher can stay as it is while what it starts changes.
    pub(crate) async fn prove_store(
        &self,
        program: VendorProgram,
        vendor: &str,
        capability: &AccountCapability,
        executable: &Path,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), String> {
        let identity = accounts::executable_identity(executable)
            .map_err(|_| "its executable can't be read".to_owned())?;
        let record = PrivateRecord::proved_store(vendor).map_err(|error| error.to_string())?;
        let check = StoreCheck {
            program,
            capability,
            executable,
        };
        let observed = self.version_apart(check, cancellation).await?;
        let proved = format!("{identity}\n{}", observed.answer);
        if record.proves(&proved) {
            return Ok(());
        }
        let refuse = |why: &str| format!("version {} {why}", observed.shown);
        let adapter = account_vendor(program);
        let mut readings = Vec::new();
        for with_sample in [true, false] {
            // A status command may exit otherwise for the empty home, so the
            // whole answer alone decides.
            let output = self
                .ask_apart(check, &capability.arguments, with_sample, cancellation)
                .await
                .map_err(|why| refuse(&why))?;
            if output.stdout_truncated() {
                return Err(refuse("did not end its answer"));
            }
            readings.push(adapter.read_inspection(&String::from_utf8_lossy(output.stdout())));
        }
        if !AccountCapability::proved_by(&readings[0], &readings[1]) {
            return Err(refuse("did not use the file store it was given"));
        }
        // An update during the check proves nothing of what runs next.
        if self.version_apart(check, cancellation).await.as_ref() != Ok(&observed)
            || accounts::executable_identity(executable).ok().as_ref() != Some(&identity)
        {
            return Err(refuse("was updated during the check"));
        }
        record.write(&proved).map_err(|error| error.to_string())
    }

    /// The version a checked executable says it is, in an empty home.
    async fn version_apart(
        &self,
        check: StoreCheck<'_>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<ShownVersion, String> {
        let arguments = &check.capability.version_arguments;
        let output = self
            .ask_apart(check, arguments, false, cancellation)
            .await?;
        ShownVersion::read(&output).ok_or_else(|| "it does not say its version".to_owned())
    }

    /// What a checked executable prints for `arguments` in a new empty home,
    /// which holds the capability's sample login when `with_sample`.
    async fn ask_apart(
        &self,
        StoreCheck {
            program,
            capability,
            executable,
        }: StoreCheck<'_>,
        arguments: &[&'static str],
        with_sample: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<ProcessOutput, String> {
        let root =
            TemporaryRoot::resolve(Some(&env::temp_dir())).map_err(|error| error.to_string())?;
        let home = SecureTempDir::create(&root, "larch-account-check-")
            .map_err(|error| error.to_string())?;
        if with_sample {
            let sample = home.path().join(capability.sample_path);
            if let Some(parent) = sample.parent() {
                root.ensure_directory(parent)
                    .map_err(|error| error.to_string())?;
            }
            atomic_write_utf8_in(&root, &sample, &capability.sample, true, 0o600)
                .map_err(|error| error.to_string())?;
        }
        let check = ProcessRequest::new(
            ExternalProgram::Vendor(program),
            arguments.iter().copied(),
            home.path().to_path_buf(),
            capability.timeout,
            Duration::from_secs(1),
            NonZeroUsize::new(64 * 1024).unwrap_or(NonZeroUsize::MIN),
        )
        .map_err(|error| error.to_string())?
        .with_environment(ChildEnvironment::NoOpenBrowser, "1");
        let operator = Operator {
            home: home.path(),
            variable: &|_| None,
            is_file: &|_| false,
        };
        let launch = PreparedLaunch {
            set: account_vendor(program).managed_environment(home.path(), operator),
            executable: Some(executable.to_path_buf()),
            ..PreparedLaunch::default()
        };
        self.run_prepared(check, &launch, cancellation, None)
            .await
            .map_err(|error| error.to_string())
    }

    async fn run_prepared(
        &self,
        request: ProcessRequest,
        launch: &PreparedLaunch,
        cancellation: &dyn ProcessCancellation,
        sinks: Option<ProcessSinks>,
    ) -> Result<ProcessOutput, ProcessError> {
        self.observe(ProcessEventKind::Started, &request, None);
        let mut child = match spawn_child(&request, launch) {
            Ok(child) => self.spawned(child),
            Err(error) => {
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(process_io_error(
                    ProcessErrorKind::Spawn,
                    "cannot spawn external process",
                    &error,
                ));
            }
        };
        let deadline = time::Instant::now() + request.timeout();
        let keeps_status = sinks.is_some();
        let streams = match Captures::start(&mut child, &request, sinks) {
            Ok(streams) => streams,
            Err(error) => {
                let cleanup = shutdown_child(&mut child, request.shutdown_grace()).await;
                self.observe(ProcessEventKind::Failed, &request, None);
                return cleanup.map_or_else(
                    |cleanup_error| {
                        Err(process_io_error(
                            ProcessErrorKind::Termination,
                            "cannot clean up external process after pipe setup failure",
                            &cleanup_error,
                        ))
                    },
                    |_status| Err(error),
                );
            }
        };
        let wait = wait_for_child(&mut child, &request, cancellation, keeps_status).await;
        let (status, mut interrupted) = match wait {
            Ok(result) => result,
            Err(error) => {
                streams.abort().await;
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(error);
            }
        };
        // Reap before draining, so a left-behind process that holds a pipe
        // cannot keep the call open; the capture tasks keep what it wrote.
        if interrupted.is_none() && request.reaps_group_on_exit() {
            reap_left_behind(&mut child, request.shutdown_grace()).await;
        }
        let given_up = given_up(cancellation, deadline, late_capture(keeps_status));
        let (finished, cut_off) =
            finish_streams(&mut child, streams, &request, given_up, interrupted).await;
        interrupted = interrupted.or(cut_off);
        let captured_pair = match finished {
            Ok(captured) => captured,
            Err(error) => {
                let event = match cut_off {
                    Some(ProcessErrorKind::Cancelled) => ProcessEventKind::Cancelled,
                    Some(_) => ProcessEventKind::TimedOut,
                    None => ProcessEventKind::Failed,
                };
                self.observe(event, &request, None);
                if !keeps_status && cut_off != Some(ProcessErrorKind::Cancelled) {
                    return Err(error);
                }
                // The child has ended, and its status outlives the lost output.
                // A cancellation without it would say that the child never ran.
                let ended = ProcessOutput::new(
                    ProcessStatus::new(status.success(), status.code()),
                    Vec::new(),
                    Vec::new(),
                    true,
                    true,
                );
                let (kind, why) = interrupted.map_or_else(
                    || (error.kind(), error.message()),
                    |kind| (kind, interruption_message(kind)),
                );
                return Err(ProcessError::new(kind, why, Some(ended)));
            }
        };
        let output = ProcessOutput::new(
            ProcessStatus::new(status.success(), status.code()),
            captured_pair.stdout.bytes,
            captured_pair.stderr.bytes,
            captured_pair.stdout.truncated,
            captured_pair.stderr.truncated,
        );
        if let Some(kind) = interrupted {
            let event = match kind {
                ProcessErrorKind::Cancelled => ProcessEventKind::Cancelled,
                ProcessErrorKind::TimedOut => ProcessEventKind::TimedOut,
                _ => ProcessEventKind::Failed,
            };
            self.observe(event, &request, Some(&output));
            return Err(ProcessError::new(
                kind,
                interruption_message(kind),
                Some(output),
            ));
        }
        self.observe(ProcessEventKind::Exited, &request, Some(&output));
        Ok(output)
    }

    async fn run_with_files_owned(
        &self,
        request: ProcessRequest,
        cancellation: &dyn ProcessCancellation,
        routing: ProcessFileRouting,
    ) -> Result<ProcessOutput, ProcessError> {
        if cancellation.is_cancelled() {
            self.observe(ProcessEventKind::Cancelled, &request, None);
            return Err(ProcessError::new(
                ProcessErrorKind::Cancelled,
                "external process cancelled before spawn",
                None,
            ));
        }
        let launch = self.admit(&request, cancellation).await?;
        self.observe(ProcessEventKind::Started, &request, None);
        let mut child = match spawn_child_with_files(&request, &launch, &routing) {
            Ok(child) => self.spawned(child),
            Err(error) => {
                self.observe(ProcessEventKind::Failed, &request, None);
                return Err(process_io_error(
                    ProcessErrorKind::Spawn,
                    "cannot spawn external process",
                    &error,
                ));
            }
        };
        let (status, interrupted) =
            match wait_for_child(&mut child, &request, cancellation, false).await {
                Ok(result) => result,
                Err(error) => {
                    self.observe(ProcessEventKind::Failed, &request, None);
                    return Err(error);
                }
            };
        if interrupted.is_none() && request.reaps_group_on_exit() {
            reap_left_behind(&mut child, request.shutdown_grace()).await;
        }
        // File-routed output deliberately remains on disk. Keeping it out of this
        // bounded in-memory carrier lets policy watchers inspect long-running
        // streams without reopening an arbitrary spawn path.
        let output = ProcessOutput::new(
            ProcessStatus::new(status.success(), status.code()),
            Vec::new(),
            Vec::new(),
            false,
            false,
        );
        if let Some(kind) = interrupted {
            let event = match kind {
                ProcessErrorKind::Cancelled => ProcessEventKind::Cancelled,
                ProcessErrorKind::TimedOut => ProcessEventKind::TimedOut,
                _ => ProcessEventKind::Failed,
            };
            self.observe(event, &request, Some(&output));
            return Err(ProcessError::new(
                kind,
                interruption_message(kind),
                Some(output),
            ));
        }
        self.observe(ProcessEventKind::Exited, &request, Some(&output));
        Ok(output)
    }

    /// Run a typed process with its streams routed directly to files or inherited
    /// descriptors.
    ///
    /// The normal bounded [`ExternalProcessRunner`] surface remains the default.
    /// This narrow variant exists for vendor launchers that need a durable stream
    /// while the child is still alive, such as a bounded policy-rejection watcher.
    pub fn run_with_files<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
        routing: ProcessFileRouting,
    ) -> ProcessFuture<'a> {
        Box::pin(self.run_with_files_owned(request, cancellation, routing))
    }

    /// Run a typed process and write each stream to its sink as it arrives.
    ///
    /// Both pipes are drained to their end at once, in bounded memory and with
    /// no output limit. The output returned holds no bytes. A stream of it is
    /// `truncated` when its sink refused bytes: the pipe is drained all the
    /// same, so a full disk neither blocks the child nor hides its status. An
    /// error after the child's end holds that status too. It is `TimedOut` only
    /// when the deadline stopped the child, and `Capture` when the child had
    /// ended by itself and something still held its pipes at the deadline.
    /// Nothing looks for an answer in the output, so only its limit ends a
    /// [`StdinHold`].
    pub fn run_with_sinks<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
        sinks: ProcessSinks,
    ) -> ProcessFuture<'a> {
        Box::pin(self.run_owned(request, cancellation, Some(sinks)))
    }
}

impl Default for TokioProcessRunner {
    fn default() -> Self {
        Self::new(Arc::new(NoopProcessObserver))
    }
}

/// How long the search for a file's holders may take.
const OPEN_FILE_PROBE_LIMIT: Duration = Duration::from_secs(3);

/// What `lsof` ends with when no process has the file open.
const LSOF_NO_MATCH: i32 = 1;

/// Result of the bounded host open-file probe used by Git index-lock recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenFileHolderStatus {
    Held,
    Absent,
    Unverifiable,
}

/// Read the command name of one process identifier for an audit record.
///
/// Whitespace runs collapse to `_` so the name stays one field in a
/// space-separated record. Returns `None` when the probe fails or the process is
/// gone, which callers render as the unknown marker rather than failing.
pub async fn probe_process_command_name<R: ExternalProcessRunner>(
    runner: &R,
    process_id: u32,
    cancellation: &dyn ProcessCancellation,
) -> Option<String> {
    let request = process_utility_request(
        HostUtilityProgram::Ps,
        ["-o", "comm=", "-p", &process_id.to_string()],
        Duration::from_secs(3),
        Duration::from_secs(1),
        NonZeroUsize::new(16 * 1024).unwrap_or(NonZeroUsize::MIN),
    )
    .ok()?;
    let output = runner.run(request, cancellation).await.ok()?;
    let name = std::str::from_utf8(output.stdout())
        .ok()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_");
    (!name.is_empty()).then_some(name)
}

/// Determine whether another process has one absolute file path open.
pub async fn probe_open_file_holder<R: ExternalProcessRunner>(
    runner: &R,
    path: &Path,
    working_directory: &Path,
    cancellation: &dyn ProcessCancellation,
) -> OpenFileHolderStatus {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
        return OpenFileHolderStatus::Unverifiable;
    }
    let request = ProcessRequest::new(
        ExternalProgram::HostUtility(HostUtilityProgram::Lsof),
        [OsString::from("-t"), OsString::from("--"), path.into()],
        working_directory.to_path_buf(),
        OPEN_FILE_PROBE_LIMIT,
        Duration::from_secs(1),
        NonZeroUsize::new(16 * 1024).unwrap_or(NonZeroUsize::MIN),
    );
    let Ok(request) = request else {
        return OpenFileHolderStatus::Unverifiable;
    };
    let Ok(output) = runner.run(request, cancellation).await else {
        return OpenFileHolderStatus::Unverifiable;
    };
    if !output.status().success() {
        // `lsof` ends with 1 when it found nobody. One that a signal ended has
        // no exit code and proves nothing.
        let ended_unmatched = output.status().code() == Some(LSOF_NO_MATCH);
        return if ended_unmatched && output.stdout().is_empty() && output.stderr().is_empty() {
            OpenFileHolderStatus::Absent
        } else {
            OpenFileHolderStatus::Unverifiable
        };
    }
    let current = std::process::id();
    let mut saw_pid = false;
    for line in output.stdout().split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            return OpenFileHolderStatus::Unverifiable;
        };
        let Ok(pid) = text.parse::<u32>() else {
            return OpenFileHolderStatus::Unverifiable;
        };
        saw_pid = true;
        if pid != current {
            return OpenFileHolderStatus::Held;
        }
    }
    if saw_pid {
        OpenFileHolderStatus::Absent
    } else {
        OpenFileHolderStatus::Unverifiable
    }
}

/// Determine from the kernel alone whether another process has `path` open.
///
/// `None` where only [`probe_open_file_holder`] can tell. On macOS the answer
/// is final: `lsof` reads all that each process has open, and on a loaded host
/// took over a minute for one file, far past its time limit. As with `lsof`, a
/// process of another account is left out. A file of another account is
/// `Unverifiable`, and so is a cancelled search or one past the time limit.
pub async fn probe_open_file_holder_in_kernel(
    path: &Path,
    cancellation: &Cancellation,
) -> Option<OpenFileHolderStatus> {
    #[cfg(target_os = "macos")]
    let status = Some(darwin_holder_within(OPEN_FILE_PROBE_LIMIT, path, cancellation).await);
    #[cfg(not(target_os = "macos"))]
    let status = {
        let _ = (path, cancellation);
        None
    };
    status
}

#[cfg(target_os = "macos")]
async fn darwin_holder_within(
    limit: Duration,
    path: &Path,
    cancellation: &Cancellation,
) -> OpenFileHolderStatus {
    let path = path.to_path_buf();
    let (started, cancelled) = (std::time::Instant::now(), cancellation.clone());
    let given_up = move || cancelled.is_cancelled() || started.elapsed() >= limit;
    let search = move || darwin_open_file_holder(&path, given_up);
    bounded_holder_search(cancellation, limit, search).await
}

/// Run `search` off the runtime thread, so that a signal is seen meanwhile.
///
/// A kernel call cannot be stopped: a search given up runs on to its end, and
/// the runtime's shutdown waits for it.
#[cfg(any(test, target_os = "macos"))]
async fn bounded_holder_search(
    cancellation: &Cancellation,
    limit: Duration,
    search: impl FnOnce() -> OpenFileHolderStatus + Send + 'static,
) -> OpenFileHolderStatus {
    let searched = async { tokio::task::spawn_blocking(search).await };
    match crate::runtime::run_until(cancellation, limit, searched).await {
        Ok(Ok(status)) => status,
        Ok(Err(_)) | Err(_) => OpenFileHolderStatus::Unverifiable,
    }
}

/// This process holds the file open during the search, so a search that did not
/// find this process is no search. What replaced the file is not followed or
/// waited for.
///
/// The kernel's own search by path passes over a whole process when one of its
/// files is closed meanwhile, so it can miss the holder and proves nothing. It
/// comes second, to find a process that only maps the file.
#[cfg(target_os = "macos")]
fn darwin_open_file_holder(path: &Path, given_up: impl Fn() -> bool) -> OpenFileHolderStatus {
    use std::os::unix::fs::MetadataExt as _;

    let Ok(open) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    else {
        return OpenFileHolderStatus::Unverifiable;
    };
    let Ok(file) = open.metadata() else {
        return OpenFileHolderStatus::Unverifiable;
    };
    // The kernel tells nothing of another account's processes, and a file of that
    // account is most likely held by one.
    if !file.is_file() || file.uid() != nix::unistd::geteuid().as_raw() {
        return OpenFileHolderStatus::Unverifiable;
    }
    let holds = |pid| {
        darwin_open_vnodes(pid).map(|vnodes| {
            let is_file = |vnode: &OpenVnode| {
                darwin_same_device(vnode.stat.vst_dev, file.dev())
                    && vnode.stat.vst_ino == file.ino()
            };
            vnodes.iter().any(is_file)
        })
    };
    let Some(processes) = darwin_read_processes(holds) else {
        return OpenFileHolderStatus::Unverifiable;
    };
    let own = std::process::id();
    let holds = |other: bool| {
        let mut processes = processes.iter();
        processes.any(|(pid, holds)| *holds && (*pid != own) == other)
    };
    if holds(true) {
        return OpenFileHolderStatus::Held;
    }
    if !holds(false) {
        return OpenFileHolderStatus::Unverifiable;
    }
    // A search that lacks this process passed over it, or could not be made.
    for _ in 0..6 {
        if given_up() {
            break;
        }
        let holders = libproc::processes::pids_by_path(path, false, false).unwrap_or_default();
        if holders.iter().any(|pid| *pid != own) {
            return OpenFileHolderStatus::Held;
        }
        if holders.contains(&own) {
            return OpenFileHolderStatus::Absent;
        }
    }
    OpenFileHolderStatus::Unverifiable
}

/// What `proc_pidfdinfo` answers for `PROC_PIDFDVNODEINFO`: a file that a process
/// has open.
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct OpenVnode {
    _file: libproc::net_info::ProcFileInfo,
    stat: libproc::net_info::VInfoStat,
    /// Type, padding and file system.
    _more: [i32; 4],
}

#[cfg(target_os = "macos")]
impl libproc::file_info::PIDFDInfo for OpenVnode {
    fn flavor() -> libproc::file_info::PIDFDInfoFlavor {
        libproc::file_info::PIDFDInfoFlavor::VNodeInfo
    }
}

/// The descriptors of `pid`, or `None` when the kernel doesn't list them.
#[cfg(target_os = "macos")]
fn darwin_descriptors(pid: i32) -> Option<Vec<libproc::file_info::ProcFDInfo>> {
    use libproc::{
        bsd_info::BSDInfo,
        file_info::ListFDs,
        proc_pid::{listpidinfo, pidinfo},
    };
    use nix::errno::Errno;

    let table = pidinfo::<BSDInfo>(pid, 0).ok()?.pbi_nfiles;
    let mut room = usize::try_from(table).ok()? + 32;
    loop {
        Errno::clear();
        match listpidinfo::<ListFDs>(pid, room) {
            // A full list may be a cut one.
            Ok(listed) if listed.len() >= room => room *= 2,
            Ok(listed) => return Some(listed),
            // `libproc` takes an empty list for an error.
            Err(_) if Errno::last_raw() == 0 => return Some(Vec::new()),
            Err(_) => return None,
        }
    }
}

/// The files `pid` has open, or `None` when the kernel doesn't tell them all.
///
/// One that was closed after it was listed is left out. So is one that macOS
/// protects from every other program, as the stores of some system services: the
/// kernel never tells which file that is.
#[cfg(target_os = "macos")]
fn darwin_open_vnodes(pid: i32) -> Option<Vec<OpenVnode>> {
    use libproc::file_info::{ProcFDType, pidfdinfo};
    use nix::errno::Errno;

    let mut vnodes = Vec::new();
    for file in darwin_descriptors(pid)? {
        if matches!(ProcFDType::from(file.proc_fdtype), ProcFDType::VNode) {
            match pidfdinfo(pid, file.proc_fd) {
                Ok(vnode) => vnodes.push(vnode),
                Err(_) => match Errno::last() {
                    Errno::EBADF | Errno::EPERM => {}
                    _ => return None,
                },
            }
        }
    }
    Some(vnodes)
}

/// The working directory of every other process this account can see.
///
/// Read from the kernel on macOS and from `/proc` elsewhere. `None` when they
/// cannot be read, so a caller that deletes fails closed.
#[must_use]
pub fn probe_working_directories() -> Option<Vec<std::path::PathBuf>> {
    #[cfg(target_os = "macos")]
    let paths = darwin_working_directories(darwin_working_directory);
    #[cfg(not(target_os = "macos"))]
    let paths = procfs_working_directories(Path::new("/proc"), |link| std::fs::read_link(link));
    paths
}

/// What `proc_pidinfo` answers for `PROC_PIDVNODEPATHINFO`: a process's
/// working directory and root.
#[cfg(target_os = "macos")]
#[repr(transparent)]
struct VnodePaths(nix::libc::proc_vnodepathinfo);

#[cfg(target_os = "macos")]
impl libproc::proc_pid::PIDInfo for VnodePaths {
    fn flavor() -> libproc::proc_pid::PidInfoFlavor {
        libproc::proc_pid::PidInfoFlavor::VNodePathInfo
    }
}

/// The working directory of `pid`, or `None` when the kernel doesn't tell it, or
/// gives a path that leads elsewhere.
#[cfg(target_os = "macos")]
fn darwin_working_directory(pid: i32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;

    let info = libproc::proc_pid::pidinfo::<VnodePaths>(pid, 0).ok()?;
    let directory = info.0.pvi_cdir;
    let path: Vec<u8> = directory
        .vip_path
        .as_flattened()
        .iter()
        .map(|byte| byte.to_ne_bytes()[0])
        .take_while(|byte| *byte != 0)
        .collect();
    let path = std::path::PathBuf::from(OsString::from_vec(path));
    let at = directory.vip_vi.vi_stat;
    darwin_leads_to(&path, at.vst_dev, at.vst_ino).then_some(path)
}

/// Whether the kernel's number of a device is the one that `stat` gives: the kernel
/// gives it in 32 bits, `stat` with its sign.
#[cfg(target_os = "macos")]
fn darwin_same_device(kernel: u32, stat: u64) -> bool {
    u64::from(kernel) == stat & u64::from(u32::MAX)
}

/// Whether `path` is where the directory `inode` of the device `device` is.
///
/// A path that lacks its first directories can lead to another one, or nowhere,
/// while its own is still there (#10567). One that was deleted keeps its old path,
/// and one that this account may not look at can't be compared.
#[cfg(target_os = "macos")]
fn darwin_leads_to(path: &Path, device: u32, inode: u64) -> bool {
    use std::{io::ErrorKind, os::unix::fs::MetadataExt as _};

    let gone = |path: &Path| {
        path.symlink_metadata()
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    };
    match path.metadata() {
        Ok(there) if darwin_same_device(device, there.dev()) && there.ino() == inode => true,
        Err(error) if !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            true
        }
        // The system's own path of a directory by its number.
        _ => gone(Path::new(&format!("/.vol/{device}/{inode}"))),
    }
}

/// Whether `path` can be a whole answer of the kernel. A look-up of the name that
/// fails is no error to the kernel: the path is then empty, or lacks its first
/// directories.
#[cfg(target_os = "macos")]
fn darwin_whole_path(path: &Path) -> bool {
    let mut parts = path.components();
    let root = parts.next() == Some(std::path::Component::RootDir);
    root && parts
        .next()
        .is_none_or(|first| Path::new("/").join(first).symlink_metadata().is_ok())
}

/// The working directories from one kernel call, `read`, for each process.
///
/// A path that isn't whole counts as unread, so the scan is `None` when a process
/// keeps one. That is rare: in 60 scans of a Mac with 540 processes none had one,
/// and a process whose directory was deleted keeps its old path (#10178).
///
/// `lsof -d cwd` gives the same list, but reads all that each process has open:
/// it took seconds, and several at once slowed each other past any useful time
/// limit.
#[cfg(target_os = "macos")]
fn darwin_working_directories(
    read: impl Fn(i32) -> Option<std::path::PathBuf>,
) -> Option<Vec<std::path::PathBuf>> {
    let own = std::process::id();
    let read = |pid| read(pid).filter(|path| darwin_whole_path(path));
    let others = darwin_read_processes(read)?.into_iter();
    let paths = others.filter(|(pid, _)| *pid != own);
    Some(paths.map(|(_, path)| path).collect())
}

/// What `read` gives for each process, by its PID.
///
/// As with `lsof`, a process that ended or belongs to another account is left
/// out. This process can always be read, so a scan that did not read it is no
/// scan.
///
/// A live process of this account can fail to be read for a moment, as while it
/// becomes another program, or be missing from the list. So what a fresh list of
/// this account's processes holds and was not read is read again, and the list is
/// asked for anew, since one that becomes a setuid program then belongs to another
/// account. One that stays in the list and unread makes the scan `None`.
#[cfg(target_os = "macos")]
fn darwin_read_processes<T>(read: impl Fn(i32) -> Option<T>) -> Option<Vec<(u32, T)>> {
    use libproc::processes::{ProcFilter, pids_by_type};
    use nix::unistd::geteuid;

    let uid = geteuid().as_raw();
    let all = darwin_whole_list(|| pids_by_type(ProcFilter::All).ok())?;
    let mine = || darwin_whole_list(|| pids_by_type(ProcFilter::ByUID { uid }).ok());
    darwin_read_listed(all, mine, read)
}

#[cfg(target_os = "macos")]
fn darwin_read_listed<T>(
    all: Vec<u32>,
    mine: impl Fn() -> Option<Vec<u32>>,
    read: impl Fn(i32) -> Option<T>,
) -> Option<Vec<(u32, T)>> {
    use nix::{
        errno::Errno,
        unistd::{Pid, getpgid},
    };

    let mut found = std::collections::BTreeMap::new();
    for id in all {
        if let Some(value) = read(i32::try_from(id).ok()?) {
            found.insert(id, value);
        }
    }
    if !found.contains_key(&std::process::id()) {
        return None;
    }
    // Those that start from here on don't count, so this list only gets shorter.
    let mut unread = mine()?;
    for pause in [0, 1, 2, 5, 10, 20, 50] {
        std::thread::sleep(Duration::from_millis(pause));
        if pause > 0 {
            let listed = mine()?;
            unread.retain(|id| listed.contains(id));
        }
        let mut still = Vec::new();
        for id in unread {
            if found.contains_key(&id) {
                continue;
            }
            let pid = i32::try_from(id).ok()?;
            if let Some(value) = read(pid) {
                found.insert(id, value);
            } else if getpgid(Some(Pid::from_raw(pid))) != Err(Errno::ESRCH) {
                still.push(id);
            }
        }
        if still.is_empty() {
            return Some(found.into_iter().collect());
        }
        unread = still;
    }
    None
}

/// A list of processes from `list` that isn't cut.
///
/// `libproc` asks the kernel first how much room the list needs, which has 20
/// processes to spare, and then for the list. The kernel fills the room and drops
/// the rest without a word when more have started meanwhile. So a list without
/// room left may be a cut one, and is asked for again.
#[cfg(target_os = "macos")]
fn darwin_whole_list(list: impl Fn() -> Option<Vec<u32>>) -> Option<Vec<u32>> {
    for _ in 0..10 {
        let pids = list()?;
        if pids.len() < pids.capacity() {
            return Some(pids);
        }
    }
    None
}

/// Read `<procfs>/<pid>/cwd` of every other process with `read`. A process that
/// exited, or one of another account (permission denied), is skipped. `None`
/// when `procfs` doesn't show this process, as an unmounted one.
#[cfg(any(test, not(target_os = "macos")))]
fn procfs_working_directories(
    procfs: &Path,
    read: impl Fn(&Path) -> io::Result<std::path::PathBuf>,
) -> Option<Vec<std::path::PathBuf>> {
    let own = std::fs::read_link(procfs.join("self")).ok()?;
    std::fs::read_link(procfs.join("self/cwd")).ok()?;
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(procfs).ok()? {
        let name = entry.ok()?.file_name();
        if own.as_os_str() == name || !name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        match read(&procfs.join(&name).join("cwd")) {
            Ok(path) => paths.push(path),
            // A process that ends while its path is looked up gives `ESRCH`.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) || error.raw_os_error() == Some(nix::libc::ESRCH) => {}
            Err(_) => return None,
        }
    }
    Some(paths)
}

impl ExternalProcessRunner for TokioProcessRunner {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        Box::pin(self.run_owned(request, cancellation, None))
    }
}

/// One executable whose credential store is checked.
#[derive(Clone, Copy)]
struct StoreCheck<'a> {
    program: VendorProgram,
    capability: &'a AccountCapability,
    executable: &'a Path,
}

/// The version a checked executable said it is.
#[derive(Debug, Eq, PartialEq)]
struct ShownVersion {
    /// Identifies the whole answer.
    answer: String,
    /// Its version's line, shortened for a diagnostic.
    shown: String,
}

impl ShownVersion {
    /// `None` for a command that failed, an answer cut short, and one that is
    /// not one line of a version alone, beside lines that name none: a warning
    /// may name another program's version.
    fn read(output: &ProcessOutput) -> Option<Self> {
        if !output.status().success() || output.stdout_truncated() {
            return None;
        }
        let text = String::from_utf8_lossy(output.stdout());
        let mut versions = text.lines().filter(|line| names_version(line));
        let (Some(line), None) = (versions.next(), versions.next()) else {
            return None;
        };
        if !is_version_line(line) {
            return None;
        }
        Some(Self {
            answer: hex_lower(&Sha256::digest(output.stdout())),
            shown: line
                .trim()
                .chars()
                .filter(|character| character.is_ascii_graphic() || *character == ' ')
                .take(64)
                .collect(),
        })
    }
}

/// Whether `text` has two numbers with a dot between them anywhere.
fn names_version(text: &str) -> bool {
    text.as_bytes()
        .windows(3)
        .any(|three| three[0].is_ascii_digit() && three[1] == b'.' && three[2].is_ascii_digit())
}

/// Whether `line` is one version and nothing else but a build's name: joined
/// to it, as in `2.0-rc1`, or in parentheses after it.
fn is_version_line(line: &str) -> bool {
    let line = line.trim();
    let (word, note) = line.split_once(' ').unwrap_or((line, ""));
    let word = word.strip_prefix('v').unwrap_or(word);
    let end = word
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .unwrap_or(word.len());
    let (numbers, build) = word.split_at(end);
    let note = note.trim_start();
    numbers.contains('.')
        && numbers.split('.').all(|number| !number.is_empty())
        && build
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-+._".contains(character))
        && !names_version(build)
        && (note.is_empty() || (note.starts_with('(') && note.ends_with(')')))
        && !names_version(note)
}

/// Start `command` while no other thread of this process starts one.
///
/// macOS can't open a pipe that programs don't inherit: the standard library
/// opens it and then marks it. A program that another thread starts in between
/// keeps the pipe for its whole life. This one's output then has no end until
/// that program ends, and even `spawn` can wait for it, where no time limit and
/// no cancellation reaches. Linux marks the pipe as it opens it and needs no
/// lock, but has it too, so that both behave alike.
///
/// The lock covers the start alone: whoever holds it waits for nothing else.
fn start(command: &mut Command) -> io::Result<Child> {
    static STARTING: Mutex<()> = Mutex::new(());
    let _alone = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    command.spawn() // lint-subprocess-via-runner: ok shared process runner is the sole product owner
}

fn spawn_child(request: &ProcessRequest, launch: &PreparedLaunch) -> io::Result<OwnedChild> {
    let mut command = Command::new(launched_executable(request, launch));
    let mut arguments: Vec<OsString> = launched_arguments(request, launch).to_vec();
    request.program().append_fixed_arguments(&mut arguments);
    command
        .args(arguments)
        .current_dir(request.working_directory())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    copy_allowed_environment(&mut command, request);
    apply_account(&mut command, launch);
    #[cfg(unix)]
    command.process_group(0);
    let child = start(&mut command)?;
    OwnedChild::new(child)
}

fn spawn_child_with_files(
    request: &ProcessRequest,
    launch: &PreparedLaunch,
    routing: &ProcessFileRouting,
) -> io::Result<OwnedChild> {
    let mut command = Command::new(launched_executable(request, launch));
    let mut arguments: Vec<OsString> = launched_arguments(request, launch).to_vec();
    request.program().append_fixed_arguments(&mut arguments);
    command
        .args(arguments)
        .current_dir(request.working_directory())
        .env_clear()
        .stdin(input_stdio(routing.stdin())?)
        .kill_on_drop(true);
    let (stdout, stderr) = output_stdio(routing.output())?;
    command.stdout(stdout).stderr(stderr);
    copy_allowed_environment(&mut command, request);
    apply_account(&mut command, launch);
    #[cfg(unix)]
    command.process_group(0);
    let child = start(&mut command)?;
    OwnedChild::new(child)
}

/// How one `cargo` call of the release build ended.
#[derive(Debug)]
pub struct ReleaseCargoEnd {
    /// Its status, and none after a cancellation.
    pub status: io::Result<Option<ExitStatus>>,
    /// Whether every process of a failed or cancelled call was stopped.
    pub stopped: io::Result<()>,
}

/// Run one `cargo` call of the release build, as the leader of its own process
/// group. A failure or `cancellation` stops the call with every process below it,
/// which gets `grace` to end.
///
/// [`ProcessRequest`] cannot carry it: it takes only typed
/// [`ChildEnvironment`] names and closed programs, while this build passes
/// free-form names and sends its output to stderr.
///
/// # Errors
///
/// Returns an operating-system error when `cargo` cannot start.
pub async fn run_release_cargo(
    directory: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
    grace: Duration,
    cancellation: &Cancellation,
) -> io::Result<ReleaseCargoEnd> {
    let mut child = spawn_release_cargo(directory, arguments, environment)?;
    let status = tokio::select! {
        biased;
        status = child.wait() => status.map(Some),
        () = cancellation.cancelled() => Ok(None),
    };
    let stopped = match &status {
        Ok(Some(status)) if status.success() => Ok(()),
        _ => shutdown_child(&mut child, grace).await.map(|_| ()),
    };
    Ok(ReleaseCargoEnd { status, stopped })
}

fn spawn_release_cargo(
    directory: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> io::Result<OwnedChild> {
    let mut command = Command::new("cargo");
    command
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(io::stderr())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = start(&mut command)?;
    OwnedChild::new(child)
}

/// A login command, or the browser of one, that runs while the operator acts.
///
/// What it says stays with its caller: it may hold a private link.
pub struct SignInChild {
    child: OwnedChild,
    id: u32,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
}

impl SignInChild {
    /// The process, which leads its own process group.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// Whether it has ended, without waiting.
    pub fn has_exited(&mut self) -> bool {
        !matches!(self.child.child.try_wait(), Ok(None))
    }
}

impl ChildProcess for SignInChild {
    type Exit = ExitStatus;

    fn request_shutdown(&mut self) -> io::Result<()> {
        self.child.request_shutdown()
    }

    fn force_kill(&mut self) -> io::Result<()> {
        self.child.force_kill()
    }

    fn wait(&mut self) -> ChildWait<'_, Self::Exit> {
        self.child.wait()
    }
}

/// Spawn one login command or its browser, as the leader of its own process
/// group, with no environment but `environment`.
///
/// [`ProcessRequest`] cannot carry it: a login answers before its input ends,
/// and its output must reach neither a log nor a record.
///
/// # Errors
///
/// Returns an operating-system error when it cannot start.
pub fn spawn_sign_in(
    executable: &Path,
    arguments: &[OsString],
    environment: &[(OsString, OsString)],
    directory: &Path,
    talks: bool,
) -> io::Result<SignInChild> {
    let stream = || if talks { Stdio::piped() } else { Stdio::null() };
    let mut command = Command::new(executable);
    command
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(stream())
        .stdout(stream())
        .stderr(stream())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = start(&mut command)?;
    let id = child.id().ok_or(io::ErrorKind::NotFound)?;
    Ok(SignInChild {
        id,
        stdin: child.stdin.take(),
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        child: OwnedChild::new(child)?,
    })
}

fn input_stdio(routing: &ProcessStdinRouting) -> io::Result<Stdio> {
    match routing {
        ProcessStdinRouting::Null => Ok(Stdio::null()),
        ProcessStdinRouting::Inherit => Ok(Stdio::inherit()),
        ProcessStdinRouting::File(path) => open_confined_read(path)
            .map(Stdio::from)
            .map_err(|error| io::Error::other(error.to_string())),
    }
}

fn output_stdio(routing: &ProcessOutputRouting) -> io::Result<(Stdio, Stdio)> {
    match routing {
        ProcessOutputRouting::Combined(path) => {
            let output = open_output_file(path)?;
            let stderr = output.try_clone()?;
            Ok((Stdio::from(output), Stdio::from(stderr)))
        }
        ProcessOutputRouting::Separate { stdout, stderr } => Ok((
            Stdio::from(open_output_file(stdout)?),
            Stdio::from(open_output_file(stderr)?),
        )),
        ProcessOutputRouting::Streams { stdout, stderr } => Ok((
            optional_output_stdio(stdout.as_ref())?,
            optional_output_stdio(stderr.as_ref())?,
        )),
        ProcessOutputRouting::Inherit => Ok((Stdio::inherit(), Stdio::inherit())),
    }
}

fn optional_output_stdio(path: Option<&ConfinedPath>) -> io::Result<Stdio> {
    path.map_or_else(
        || Ok(Stdio::inherit()),
        |path| open_output_file(path).map(Stdio::from),
    )
}

fn open_output_file(path: &ConfinedPath) -> io::Result<File> {
    path.revalidate()
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut options = File::options();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(nix::libc::O_NOFOLLOW);
    options.open(path.path())
}

fn copy_allowed_environment(command: &mut Command, request: &ProcessRequest) {
    if !request.has_given_environment_only() {
        inherit_environment(command, request);
    }
    for (key, value) in request.environment() {
        command.env(key.name(), value);
    }
}

fn launched_executable<'a>(request: &'a ProcessRequest, launch: &'a PreparedLaunch) -> &'a OsStr {
    launch
        .executable
        .as_deref()
        .map_or_else(|| request.program().executable(), Path::as_os_str)
}

fn launched_arguments<'a>(request: &'a ProcessRequest, launch: &PreparedLaunch) -> &'a [OsString] {
    &request.arguments()[usize::from(launch.skip_first_argument)..]
}

/// The account's variables come last, so no launcher's own can stand.
fn apply_account(command: &mut Command, launch: &PreparedLaunch) {
    for name in &launch.remove {
        command.env_remove(name);
    }
    for (name, value) in &launch.set {
        command.env(name, value);
    }
}

#[allow(unexpected_cfgs)] // `cargo llvm-cov` supplies the coverage-only test cfg.
fn inherit_environment(command: &mut Command, request: &ProcessRequest) {
    // Without it a larch started by larch writes a profile of its own into its
    // working directory, and what it ran counts for nothing.
    if cfg!(coverage)
        && let Some(profile) = env::var_os(larch_env::LLVM_PROFILE_FILE)
    {
        command.env(larch_env::LLVM_PROFILE_FILE, profile);
    }
    for key in ChildEnvironment::production() {
        if let Some(value) = env::var_os(key.name()) {
            command.env(key.name(), value);
        }
    }
    // Credential CLIs keep only their configuration selectors. glab reads
    // GITLAB_TOKEN, GITLAB_ACCESS_TOKEN, and OAUTH_TOKEN before its own login, and
    // the cleared environment keeps them out so only the glab login answers.
    let config_selectors: &[(ChildEnvironment, &str)] = match request.program() {
        ExternalProgram::GitHub(_) => &[
            (ChildEnvironment::GhConfigDir, larch_env::GH_CONFIG_DIR),
            (ChildEnvironment::XdgConfigHome, larch_env::XDG_CONFIG_HOME),
        ],
        ExternalProgram::GitLab(_) => &[
            (ChildEnvironment::GlabConfigDir, larch_env::GLAB_CONFIG_DIR),
            (ChildEnvironment::XdgConfigHome, larch_env::XDG_CONFIG_HOME),
        ],
        _ => &[],
    };
    for (key, name) in config_selectors {
        if let Some(value) = env::var_os(name) {
            command.env(key.name(), value);
        }
    }
}

struct OwnedChild {
    child: Child,
    #[cfg(unix)]
    process_tree: OwnedProcessTree,
}

impl OwnedChild {
    fn new(child: Child) -> io::Result<Self> {
        #[cfg(unix)]
        let process_id = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or_else(|| io::Error::other("spawned child has no process group identity"))?;
        Ok(Self {
            child,
            #[cfg(unix)]
            process_tree: OwnedProcessTree::new(process_id),
        })
    }

    const fn stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    const fn stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    const fn stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }
}

impl ChildProcess for OwnedChild {
    type Exit = ExitStatus;

    fn request_shutdown(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        let result = self.process_tree.signal(TerminateSignal::Term);
        #[cfg(not(unix))]
        let result = self.child.start_kill();
        result
    }

    fn force_kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        let result = self.process_tree.signal(TerminateSignal::Kill);
        #[cfg(not(unix))]
        let result = self.child.start_kill();
        result
    }

    fn wait(&mut self) -> ChildWait<'_, Self::Exit> {
        Box::pin(self.child.wait())
    }
}

/// Wait for the child's end, its limit or its cancellation. A caller that
/// `keeps_status` gets that of a child found ended at its limit; for any other
/// the limit counts.
async fn wait_for_child(
    child: &mut OwnedChild,
    request: &ProcessRequest,
    cancellation: &dyn ProcessCancellation,
    keeps_status: bool,
) -> Result<(ExitStatus, Option<ProcessErrorKind>), ProcessError> {
    enum WaitResult {
        Exited(io::Result<ExitStatus>),
        Interrupted(ProcessErrorKind),
    }
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => WaitResult::Interrupted(ProcessErrorKind::Cancelled),
        () = time::sleep(request.timeout()) => WaitResult::Interrupted(ProcessErrorKind::TimedOut),
        status = child.wait() => WaitResult::Exited(status),
    };
    match result {
        WaitResult::Exited(Ok(status)) => Ok((status, None)),
        WaitResult::Exited(Err(wait_error)) => {
            shutdown_child(child, request.shutdown_grace())
                .await
                .map_err(|cleanup_error| {
                    process_io_error(
                        ProcessErrorKind::Termination,
                        "cannot clean up external process after wait failure",
                        &cleanup_error,
                    )
                })?;
            Err(process_io_error(
                ProcessErrorKind::Wait,
                "cannot wait for external process",
                &wait_error,
            ))
        }
        // Such a child has ended by itself, though the limit had passed too when
        // the runner came to look: nobody stopped it.
        WaitResult::Interrupted(ProcessErrorKind::TimedOut)
            if keeps_status && let Ok(Some(status)) = child.child.try_wait() =>
        {
            Ok((status, None))
        }
        WaitResult::Interrupted(kind) => shutdown_child(child, request.shutdown_grace())
            .await
            .map(|status| (status, Some(kind)))
            .map_err(|error| {
                process_io_error(
                    ProcessErrorKind::Termination,
                    "cannot terminate external process group",
                    &error,
                )
            }),
    }
}

pub(crate) struct CapturedStream {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

struct CapturedPair {
    stdout: CapturedStream,
    stderr: CapturedStream,
}

struct Captures {
    /// Has the output's tasks read what is there and end.
    last: Cancellation,
    stdin: JoinHandle<io::Result<()>>,
    stdout: JoinHandle<io::Result<CapturedStream>>,
    stderr: JoinHandle<io::Result<CapturedStream>>,
}

impl Captures {
    fn start(
        child: &mut OwnedChild,
        request: &ProcessRequest,
        sinks: Option<ProcessSinks>,
    ) -> Result<Self, ProcessError> {
        let stdin = child.stdin().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child.stdout().ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = child.stderr().ok_or_else(|| missing_pipe("stderr"))?;
        let input = request.stdin().to_vec();
        let hold = request.stdin_hold();
        let last = Cancellation::new();
        let (last_out, last_err) = (last.clone(), last.clone());
        if let Some(sinks) = sinks {
            // Nothing reads the answers here, so only the limit ends a hold.
            let stdin = tokio::spawn(write_input(stdin, input, hold, std::future::pending()));
            return Ok(Self {
                last,
                stdin,
                stdout: tokio::spawn(sink_stream(stdout, sinks.stdout, last_out)),
                stderr: tokio::spawn(sink_stream(stderr, sinks.stderr, last_err)),
            });
        }
        let limit = request.output_limit().get();
        let (watch, answered) = watch_for_answer(hold);
        let (out_ends, err_ends) = (async move { last_out.cancelled().await }, async move {
            last_err.cancelled().await;
        });
        Ok(Self {
            last,
            stdin: tokio::spawn(write_input(stdin, input, hold, answered)),
            stdout: tokio::spawn(capture_stream(stdout, limit, watch, out_ends)),
            stderr: tokio::spawn(capture_stream(stderr, limit, None, err_ends)),
        })
    }

    async fn finish(self) -> Result<CapturedPair, ProcessError> {
        join_input(self.stdin).await?;
        let stdout = join_capture(self.stdout, "stdout").await?;
        let stderr = join_capture(self.stderr, "stderr").await?;
        Ok(CapturedPair { stdout, stderr })
    }

    async fn abort(self) {
        self.stdin.abort();
        self.stdout.abort();
        self.stderr.abort();
        let _results = tokio::join!(self.stdin, self.stdout, self.stderr);
    }

    fn abort_handles(&self) -> [AbortHandle; 3] {
        [
            self.stdin.abort_handle(),
            self.stdout.abort_handle(),
            self.stderr.abort_handle(),
        ]
    }
}

/// Why to wait no longer for the output: a cancellation, or `late` at the deadline.
async fn given_up(
    cancellation: &dyn ProcessCancellation,
    deadline: time::Instant,
    late: ProcessErrorKind,
) -> ProcessErrorKind {
    tokio::select! {
        biased;
        () = cancellation.cancelled() => ProcessErrorKind::Cancelled,
        () = time::sleep_until(deadline) => late,
    }
}

/// How long the last read of what is in the pipes may take. It waits for nothing but
/// the machine, and for a sink that blocks.
const LAST_READ: Duration = Duration::from_secs(10);

/// Wait for the child's pipes to close, at most until `given_up`.
///
/// A process the leader left behind can hold a pipe open after the leader
/// exits, so the deadline and a cancellation bound this wait too. Then the
/// leader's process group, which lives while any member does, gets TERM, then
/// KILL after the grace. If the group has been ended before, by what
/// `interrupted` the child or by [`reap_left_behind`], a cancellation signals it
/// no more: its number may be another's by now. Pipes still open after one more
/// grace are read as far as they go, and given up: what came by then is kept,
/// marked as cut off. The kind says why the wait was cut off: what
/// `interrupted` the child, or else what ended the wait.
async fn finish_streams(
    child: &mut OwnedChild,
    streams: Captures,
    request: &ProcessRequest,
    given_up: impl Future<Output = ProcessErrorKind>,
    interrupted: Option<ProcessErrorKind>,
) -> (Result<CapturedPair, ProcessError>, Option<ProcessErrorKind>) {
    let aborts = streams.abort_handles();
    let last = streams.last.clone();
    let finish = streams.finish();
    tokio::pin!(finish);
    let kind = tokio::select! {
        biased;
        finished = &mut finish => return (finished, None),
        kind = given_up => interrupted.unwrap_or(kind),
    };
    // Signals are best effort: the bounded waits below decide the outcome.
    let group_ended = interrupted.is_some() || request.reaps_group_on_exit();
    let signals = kind != ProcessErrorKind::Cancelled || !group_ended;
    if signals {
        let _term = child.request_shutdown();
    }
    let graceful = time::timeout(request.shutdown_grace(), &mut finish).await;
    if signals {
        let _kill = child.force_kill();
    }
    if let Ok(finished) = graceful {
        return (finished, Some(kind));
    }
    if let Ok(finished) = time::timeout(request.shutdown_grace(), &mut finish).await {
        return (finished, Some(kind));
    }
    // Nobody may ever read the rest of the input.
    aborts[0].abort();
    last.cancel();
    if let Ok(finished) = time::timeout(LAST_READ, &mut finish).await {
        return (finished, Some(kind));
    }
    for abort in aborts {
        abort.abort();
    }
    (
        Err(ProcessError::new(kind, interruption_message(kind), None)),
        Some(kind),
    )
}

/// How often [`reap_left_behind`] checks whether the group has emptied.
#[cfg(unix)]
const REAP_POLL: Duration = Duration::from_millis(20);

/// End what a normally exited leader left in its process group: TERM, up to
/// `grace` for the group to empty, then KILL. Best effort, like the cleanup
/// in [`finish_streams`].
async fn reap_left_behind(child: &mut OwnedChild, grace: Duration) {
    #[cfg(unix)]
    {
        if !child.process_tree.root_group_exists() {
            return;
        }
        let _term = child.request_shutdown();
        let deadline = time::Instant::now() + grace;
        while child.process_tree.root_group_exists() && time::Instant::now() < deadline {
            time::sleep(REAP_POLL).await;
        }
        // Once the group has emptied its number is free for reuse, so KILL
        // only a group that still exists.
        if child.process_tree.root_group_exists() {
            let _kill = child.force_kill();
        }
    }
    #[cfg(not(unix))]
    let _unused = (child, grace);
}

/// Looks in captured output for the answer that ends a hold of the input.
pub(crate) struct AnswerWatch {
    hold: StdinHold,
    /// Where the line begins that is still incomplete.
    line: usize,
    found: Option<oneshot::Sender<()>>,
}

impl AnswerWatch {
    /// Look at `captured`, whose bytes from `new` on have just come.
    fn look(&mut self, captured: &[u8], new: usize) {
        for (end, _) in (new..)
            .zip(&captured[new..])
            .filter(|(_, byte)| **byte == b'\n')
        {
            // Read as the readers of the whole output do.
            let line = String::from_utf8_lossy(&captured[self.line..end]);
            if self.found.is_some() && self.hold.answer_in(&line).is_some() {
                self.found = None;
            }
            self.line = end + 1;
        }
    }
}

/// A watch for the answer that ends `hold`, and a future that ends when the
/// answer is complete, or when no more output can bring it.
pub(crate) fn watch_for_answer(
    hold: Option<StdinHold>,
) -> (Option<AnswerWatch>, impl Future<Output = ()> + Send) {
    let (found, answered) = oneshot::channel();
    let watch = hold.map(|hold| AnswerWatch {
        hold,
        line: 0,
        found: Some(found),
    });
    // The sender only ever goes, with the answer or with the whole watch.
    (watch, async move {
        let _gone = answered.await;
    })
}

/// Write `input` and close it: at once, or for a hold when `answered` ends or
/// the hold's limit is over.
pub(crate) async fn write_input(
    mut stdin: impl AsyncWrite + Unpin,
    input: Vec<u8>,
    hold: Option<StdinHold>,
    answered: impl Future<Output = ()>,
) -> io::Result<()> {
    stdin.write_all(&input).await?;
    stdin.flush().await?;
    if let Some(hold) = hold {
        tokio::select! {
            biased;
            () = answered => {}
            () = time::sleep(hold.limit) => {}
        }
    }
    stdin.shutdown().await
}

/// More than a pipe holds.
const PIPE_HOLDS: usize = 1024 * 1024;

/// Give `take` what comes from `stream`, until it ends or `last` does. What is there
/// already is taken then too. Whether the stream ended.
async fn read_until(
    mut stream: impl AsyncRead + Unpin,
    buffer: &mut [u8],
    last: impl Future<Output = ()>,
    mut take: impl FnMut(&[u8]),
) -> io::Result<bool> {
    tokio::pin!(last);
    loop {
        let read = tokio::select! {
            biased;
            () = &mut last => break,
            read = stream.read(buffer) => read?,
        };
        if read == 0 {
            return Ok(true);
        }
        take(&buffer[..read]);
    }
    // Bounded, since something may go on writing.
    let mut taken = 0;
    while taken < PIPE_HOLDS {
        let read = tokio::select! {
            biased;
            read = tokio::task::unconstrained(stream.read(buffer)) => read?,
            () = std::future::ready(()) => return Ok(false),
        };
        if read == 0 {
            return Ok(true);
        }
        take(&buffer[..read]);
        taken += read;
    }
    Ok(false)
}

/// Keep up to `limit` bytes of `stream`, read to its end or until `last` ends.
pub(crate) async fn capture_stream(
    stream: impl AsyncRead + Unpin,
    limit: usize,
    mut watch: Option<AnswerWatch>,
    last: impl Future<Output = ()>,
) -> io::Result<CapturedStream> {
    let mut bytes = Vec::with_capacity(limit.min(8 * 1024));
    let mut buffer = [0_u8; 8 * 1024];
    let mut truncated = false;
    let ended = read_until(stream, &mut buffer, last, |read| {
        let remaining = limit.saturating_sub(bytes.len());
        let keep = read.len().min(remaining);
        bytes.extend_from_slice(&read[..keep]);
        if let Some(watch) = &mut watch {
            watch.look(&bytes, bytes.len() - keep);
        }
        truncated |= keep != read.len();
    })
    .await?;
    truncated |= !ended;
    Ok(CapturedStream { bytes, truncated })
}

async fn sink_stream(
    stream: impl AsyncRead + Unpin,
    mut sink: Box<dyn Write + Send>,
    last: Cancellation,
) -> io::Result<CapturedStream> {
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut truncated = false;
    let ended = read_until(stream, &mut buffer, last.cancelled(), |read| {
        truncated = truncated || sink.write_all(read).is_err();
    })
    .await?;
    truncated |= sink.flush().is_err() || !ended;
    Ok(CapturedStream {
        bytes: Vec::new(),
        truncated,
    })
}

/// A task that was given up with the pipes is no fault of the input.
async fn join_input(handle: JoinHandle<io::Result<()>>) -> Result<(), ProcessError> {
    let written = match handle.await {
        Err(error) if error.is_cancelled() => return Ok(()),
        written => written,
    };
    written
        .map_err(|error| {
            ProcessError::new(
                ProcessErrorKind::Input,
                format!("external process stdin task failed: {error}"),
                None,
            )
        })?
        .map_err(|error| {
            process_io_error(
                ProcessErrorKind::Input,
                "cannot write external process stdin",
                &error,
            )
        })
}

async fn join_capture(
    handle: JoinHandle<io::Result<CapturedStream>>,
    stream: &str,
) -> Result<CapturedStream, ProcessError> {
    handle
        .await
        .map_err(|error| {
            ProcessError::new(
                ProcessErrorKind::Capture,
                format!("external process {stream} task failed: {error}"),
                None,
            )
        })?
        .map_err(|error| {
            process_io_error(
                ProcessErrorKind::Capture,
                &format!("cannot capture external process {stream}"),
                &error,
            )
        })
}

fn missing_pipe(stream: &str) -> ProcessError {
    // The child runs by now, so this is no failed launch.
    ProcessError::new(
        ProcessErrorKind::Capture,
        format!("external process {stream} pipe is unavailable"),
        None,
    )
}

fn process_io_error(kind: ProcessErrorKind, context: &str, error: &io::Error) -> ProcessError {
    ProcessError::new(kind, format!("{context}: {error}"), None)
}

/// The error of a child that had ended by itself when its capture ran out of
/// time. A caller that keeps the status is told so.
const fn late_capture(keeps_status: bool) -> ProcessErrorKind {
    if keeps_status {
        ProcessErrorKind::Capture
    } else {
        ProcessErrorKind::TimedOut
    }
}

const fn interruption_message(kind: ProcessErrorKind) -> &'static str {
    match kind {
        ProcessErrorKind::Cancelled => "external process cancelled",
        ProcessErrorKind::TimedOut => "external process timed out",
        ProcessErrorKind::Capture => "its output was still open at the time limit",
        _ => "external process failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::LarchRuntime;
    use larch_core::{
        ExternalProgram, GitCliOperation, GitHubCliOperation, GitLabCliOperation,
        HostUtilityProgram, ProcessRequest, ProcessRequestError, ScannerProgram, VendorProgram,
    };
    use larch_test_support::{
        FakeProcessRunner, NeverCancelled, ProcessOutputBuilder, TestClock, run_past_limit,
    };
    use std::{
        num::NonZeroUsize,
        sync::Mutex,
        time::{Duration, SystemTime},
    };

    #[derive(Default)]
    struct RecordingObserver(Mutex<Vec<ProcessEvent>>, Mutex<Vec<i32>>);

    impl ProcessObserver for RecordingObserver {
        fn observe(&self, event: ProcessEvent) {
            self.0.lock().expect("observer lock").push(event);
        }

        fn spawned(&self, pid: i32) {
            self.1.lock().expect("observer lock").push(pid);
        }
    }

    fn request(limit: usize) -> Result<ProcessRequest, ProcessRequestError> {
        ProcessRequest::new(
            ExternalProgram::Git(GitCliOperation::Version),
            std::iter::empty::<&str>(),
            std::env::current_dir().expect("cwd"),
            Duration::from_secs(5),
            Duration::from_millis(10),
            NonZeroUsize::new(limit).expect("non-zero limit"),
        )
    }

    #[test]
    fn captures_approved_git_output_and_structured_observations() {
        let runtime = LarchRuntime::new().expect("runtime");
        let observer = Arc::new(RecordingObserver::default());
        let runner = TokioProcessRunner::new(observer.clone());
        let output = runtime
            .block_on(runner.run(request(4096).expect("request"), &Cancellation::new()))
            .expect("Git version should run");

        assert!(output.status().success());
        assert!(String::from_utf8_lossy(output.stdout()).starts_with("git version "));
        assert_eq!(output.stderr(), [] as [u8; 0]);
        let event_kinds = {
            let events = observer.0.lock().expect("observer lock");
            (
                events.first().map(|event| event.kind()),
                events.last().map(|event| event.kind()),
            )
        };
        assert_eq!(event_kinds.0, Some(ProcessEventKind::Started));
        assert_eq!(event_kinds.1, Some(ProcessEventKind::Exited));
        let spawned = observer.1.lock().expect("observer lock").clone();
        assert!(matches!(spawned[..], [pid] if pid > 0), "{spawned:?}");
    }

    #[test]
    fn cancellation_before_spawn_does_not_launch_the_child() {
        let runtime = LarchRuntime::new().expect("runtime");
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let error = runtime
            .block_on(
                TokioProcessRunner::default().run(request(1024).expect("request"), &cancellation),
            )
            .expect_err("cancelled request should fail");
        assert_eq!(error.kind(), ProcessErrorKind::Cancelled);
        assert!(error.output().is_none());
        assert!(error.never_started());
    }

    #[test]
    fn output_capture_is_bounded_while_the_pipe_is_fully_drained() {
        let runtime = LarchRuntime::new().expect("runtime");
        let output = runtime
            .block_on(
                TokioProcessRunner::default()
                    .run(request(4).expect("request"), &Cancellation::new()),
            )
            .expect("Git version should exit");
        assert_eq!(output.stdout().len(), 4);
        assert!(output.stdout_truncated());
    }

    const ANSWER: &str = "{\"id\":1,\"result\":{\"account\":null}}\n";
    const HOLD: StdinHold = StdinHold {
        answer: 1,
        limit: Duration::from_secs(3),
    };

    /// When the server's input ended, and what was captured, for a server that
    /// says each of `pieces` a tenth of a second after the last, then waits
    /// for the end of its input.
    async fn held(pieces: &[&str], limit: usize) -> (Duration, CapturedStream) {
        let begun = time::Instant::now();
        let (input, mut asked) = tokio::io::duplex(64);
        let (mut said, output) = tokio::io::duplex(64);
        let (watch, answered) = watch_for_answer(Some(HOLD));
        let server = async {
            let mut question = [0_u8; 3];
            asked.read_exact(&mut question).await.expect("question");
            assert_eq!(&question, b"ask");
            for piece in pieces {
                tokio::select! {
                    biased;
                    _ = asked.read(&mut question) => panic!("closed before {piece:?}"),
                    () = time::sleep(Duration::from_millis(100)) => {}
                }
                said.write_all(piece.as_bytes()).await.expect("answer");
            }
            assert_eq!(asked.read(&mut question).await.expect("end"), 0);
            drop(said);
            begun.elapsed()
        };
        let (written, captured, ended) = tokio::join!(
            write_input(input, b"ask".to_vec(), Some(HOLD), answered),
            capture_stream(output, limit, watch, std::future::pending()),
            server
        );
        written.expect("input");
        (ended, captured.expect("output"))
    }

    #[tokio::test(start_paused = true)]
    async fn held_input_closes_at_the_complete_answer() {
        let initialized = "{\"id\":0,\"result\":{}}\n";
        let notice = "{\"method\":\"account/updated\",\"params\":{}}\n";
        let (half, rest) = ANSWER.split_at(9);
        let (rest, newline) = rest.split_at(rest.len() - 1);
        let (at, captured) = held(
            &[initialized, notice, "no message\n", half, rest, newline],
            4096,
        )
        .await;
        assert_eq!(at, Duration::from_millis(600));
        let whole = [initialized, notice, "no message\n", ANSWER].concat();
        assert_eq!(captured.bytes, whole.as_bytes());
        // All in one piece, with more after it.
        let together = [initialized, ANSWER, notice].concat();
        let (at, captured) = held(&[&together], 4096).await;
        assert_eq!(at, Duration::from_millis(100));
        assert_eq!(captured.bytes, together.as_bytes());
        let refused = "{\"id\":1,\"error\":{\"code\":-32603}}\n";
        assert_eq!(held(&[refused], 4096).await.0, Duration::from_millis(100));
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_with_bytes_that_are_no_text_closes_held_input() {
        let begun = time::Instant::now();
        let (input, _asked) = tokio::io::duplex(64);
        let (mut said, output) = tokio::io::duplex(64);
        let (watch, answered) = watch_for_answer(Some(HOLD));
        said.write_all(b"{\"id\":1,\"result\":\"\xff\"}\n")
            .await
            .expect("answer");
        tokio::select! {
            written = write_input(input, Vec::new(), Some(HOLD), answered) => written.expect("input"),
            _ = capture_stream(output, 64, watch, std::future::pending()) => panic!("the output is still open"),
        }
        assert_eq!(begun.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn held_input_closes_at_its_limit_without_the_answer() {
        for pieces in [
            &[][..],
            &["{\"id\":0,\"result\":{}}\n"],
            &["{\"method\":\"account/updated\",\"params\":{}}\n"],
            &["{\"id\":1,\"result\":\n"],
            &[ANSWER.trim_end()],
        ] {
            assert_eq!(held(pieces, 4096).await.0, HOLD.limit, "{pieces:?}");
        }
        // An answer past what is kept is not read, so it ends nothing.
        let (at, captured) = held(&["a long notice\n", ANSWER], 20).await;
        assert_eq!(at, HOLD.limit);
        assert!(captured.truncated);
        assert_eq!(captured.bytes.len(), 20);
    }

    #[tokio::test(start_paused = true)]
    async fn held_input_closes_when_no_more_output_can_come() {
        let begun = time::Instant::now();
        let (input, _asked) = tokio::io::duplex(64);
        let (watch, answered) = watch_for_answer(Some(HOLD));
        let (written, captured) = tokio::join!(
            write_input(input, Vec::new(), Some(HOLD), answered),
            capture_stream(tokio::io::empty(), 64, watch, std::future::pending())
        );
        written.expect("input");
        assert_eq!(captured.expect("output").bytes, [] as [u8; 0]);
        assert_eq!(begun.elapsed(), Duration::ZERO);
    }

    /// A child that takes its question, does what `then` says, and lives as long
    /// as its input is open, which only its answer can close in time.
    #[cfg(unix)]
    fn server(place: &Path, then: &str) -> ProcessRequest {
        std::fs::write(
            place.join("Makefile"),
            format!("all:\n\t@read -r question || exit 1; {then}; cat\n"),
        )
        .expect("makefile");
        ProcessRequest::new(
            ExternalProgram::Check(larch_core::checked_run::CheckProgram::Make),
            ["all"],
            place.to_path_buf(),
            Duration::from_secs(60),
            Duration::from_millis(50),
            NonZeroUsize::new(4096).expect("limit"),
        )
        .expect("request")
        .with_stdin("ask\n")
        .with_stdin_hold(Some(StdinHold {
            answer: 1,
            limit: Duration::from_secs(3600),
        }))
    }

    #[cfg(unix)]
    #[test]
    fn a_server_ends_after_its_answer() {
        let place = tempfile::tempdir().expect("place");
        let request = server(place.path(), &format!("echo '{}'", ANSWER.trim_end()));
        let output = LarchRuntime::new()
            .expect("runtime")
            .block_on(TokioProcessRunner::default().run(request, &Cancellation::new()))
            .expect("the answer closes the input");
        assert!(output.status().success());
        assert_eq!(output.stdout(), ANSWER.as_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_ends_a_server_that_does_not_answer() {
        let place = tempfile::tempdir().expect("place");
        let asked = place.path().join("asked");
        nix::unistd::mkfifo(&asked, nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        let cancellation = Cancellation::new();
        let stop = cancellation.clone();
        // Reads what the child writes once it has its question, and not the
        // pipe's end: on macOS that can stay away, though the writer has closed.
        let stopper = std::thread::spawn(move || {
            let mut said = [0; 6];
            std::io::Read::read_exact(&mut File::open(asked).expect("pipe"), &mut said)
                .expect("asked");
            assert_eq!(&said, b"asked\n");
            stop.cancel();
        });
        let request = server(place.path(), "echo asked > asked");
        let error = LarchRuntime::new()
            .expect("runtime")
            .block_on(TokioProcessRunner::default().run(request, &cancellation))
            .expect_err("stopped");
        assert_eq!(error.kind(), ProcessErrorKind::Cancelled);
        stopper.join().expect("stopper");
    }

    /// Each child has three tasks for its pipes besides the task that waits for
    /// it, so these need several times as many tasks as a runtime has workers.
    #[cfg(unix)]
    #[test]
    fn a_stop_ends_more_children_than_the_runtime_has_workers() {
        let place = tempfile::tempdir().expect("place");
        let places: Vec<_> = (0..8)
            .map(|child| place.path().join(child.to_string()))
            .collect();
        let cancellation = Cancellation::new();
        LarchRuntime::new().expect("runtime").block_on(async {
            let mut children = tokio::task::JoinSet::new();
            for place in &places {
                std::fs::create_dir(place).expect("folder");
                let request = server(place, "echo $$PPID > started");
                let stop = cancellation.child();
                children
                    .spawn(async move { TokioProcessRunner::default().run(request, &stop).await });
            }
            let started = |place: &std::path::PathBuf| {
                std::fs::read_to_string(place.join("started"))
                    .is_ok_and(|text| text.ends_with('\n'))
            };
            time::timeout(Duration::from_mins(1), async {
                while !places.iter().all(started) {
                    let early = children.try_join_next();
                    assert!(early.is_none(), "ended before the stop: {early:?}");
                    time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("every child starts");
            cancellation.cancel();
            for end in children.join_all().await {
                assert_eq!(
                    end.expect_err("stopped").kind(),
                    ProcessErrorKind::Cancelled
                );
            }
        });
        for place in places {
            let pid = std::fs::read_to_string(place.join("started")).expect("process");
            let pid = nix::unistd::Pid::from_raw(pid.trim().parse().expect("process ID"));
            assert_eq!(
                nix::sys::signal::kill(pid, None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
    }

    /// Each child names its open files. With another's pipe it names more than
    /// the first, which started alone.
    ///
    /// It runs in a process of its own, where no other test opens a pipe or
    /// starts a program past the runner.
    #[cfg(target_os = "macos")]
    #[test]
    fn programs_started_at_once_do_not_inherit_each_others_pipes() {
        const ALONE: &str = "LARCH_TEST_STARTS_ALONE";
        const THREADS: usize = 16;
        const ROUNDS: usize = 8;
        let Some(ran) = std::env::var_os(ALONE) else {
            let temp = tempfile::tempdir().expect("temp");
            let ran = temp.path().join("ran");
            let name = std::thread::current().name().expect("name").to_owned();
            let status = std::process::Command::new(std::env::current_exe().expect("test binary")) // lint-subprocess-via-runner: ok test-only child, in which no other test starts a program
                .args(["--exact", &name, "--nocapture"])
                .env(ALONE, &ran)
                .status()
                .expect("a process of its own");
            assert!(status.success(), "{status}");
            assert!(ran.exists(), "no test {name} ran");
            return;
        };
        let runtime = LarchRuntime::new().expect("runtime");
        let open_files = || {
            runtime.block_on(async {
                let mut command = Command::new("/bin/sh"); // lint-subprocess-via-runner: ok the runner's own start is under test
                command
                    .args(["-c", "echo /dev/fd/*"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let output = start(&mut command)?.wait_with_output().await?;
                Ok::<_, io::Error>(String::from_utf8_lossy(&output.stdout).into_owned())
            })
        };
        let own = open_files().expect("a child that starts alone");
        for stream in ["/dev/fd/0", "/dev/fd/1", "/dev/fd/2"] {
            assert!(own.split_whitespace().any(|file| file == stream), "{own}");
        }
        let at_once = std::sync::Barrier::new(THREADS);
        // A child that fails is judged after the last round: the other threads
        // wait for this one at the start of each.
        let seen: Vec<io::Result<String>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..THREADS)
                .map(|_| {
                    scope.spawn(|| {
                        (0..ROUNDS)
                            .map(|_| {
                                at_once.wait();
                                open_files()
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|thread| thread.join().expect("thread"))
                .collect()
        });
        assert_eq!(seen.len(), THREADS * ROUNDS);
        let foreign: Vec<_> = seen
            .iter()
            .filter(|files| files.as_ref().ok() != Some(&own))
            .collect();
        assert!(
            foreign.is_empty(),
            "{} of {}: {foreign:?}",
            foreign.len(),
            seen.len()
        );
        std::fs::write(ran, "").expect("ran");
    }

    /// `recipe`, to be run by `make` in `place`.
    #[cfg(unix)]
    fn made(
        place: &Path,
        recipe: &str,
        timeout: Duration,
        grace: Duration,
        limit: usize,
    ) -> ProcessRequest {
        std::fs::write(place.join("Makefile"), format!("all:\n\t@{recipe}\n")).expect("makefile");
        ProcessRequest::new(
            ExternalProgram::Check(larch_core::checked_run::CheckProgram::Make),
            ["all"],
            place.to_path_buf(),
            timeout,
            grace,
            NonZeroUsize::new(limit).expect("limit"),
        )
        .expect("request")
    }

    /// Run `recipe` by `make` in `place`, its output going to sinks.
    #[cfg(unix)]
    fn sunk<C: larch_core::ProcessCancellation>(
        place: &Path,
        recipe: &str,
        timeout: Duration,
        cancellation: C,
    ) -> impl Future<Output = Result<ProcessOutput, ProcessError>> {
        let request = made(place, recipe, timeout, Duration::from_millis(50), 1);
        let sinks = ProcessSinks {
            stdout: Box::new(io::sink()),
            stderr: Box::new(io::sink()),
        };
        async move {
            TokioProcessRunner::default()
                .run_with_sinks(request, &cancellation, sinks)
                .await
        }
    }

    /// Never cancels. Asked again once `limit` is over on the runtime's clock, it
    /// lets `make` end and returns when it has, so the runner finds both its
    /// deadline passed and an ended child.
    #[cfg(unix)]
    struct EndsAtTheLimit {
        place: std::path::PathBuf,
        limit: Duration,
    }

    #[cfg(unix)]
    impl EndsAtTheLimit {
        /// `make` has ended, and nobody has asked for its status.
        fn has_ended(&self) -> bool {
            let Ok(pid) = std::fs::read_to_string(self.place.join("child")) else {
                return false;
            };
            let state = std::process::Command::new("ps") // lint-subprocess-via-runner: ok it blocks the runner under test on purpose
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .expect("ps");
            state.stdout.trim_ascii_start().starts_with(b"Z")
        }
    }

    #[cfg(unix)]
    impl larch_core::ProcessCancellation for EndsAtTheLimit {
        fn is_cancelled(&self) -> bool {
            false
        }

        fn cancelled(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            let begun = time::Instant::now();
            let mut ended = false;
            Box::pin(std::future::poll_fn(move |_| {
                if !ended && begun.elapsed() >= self.limit {
                    std::fs::write(self.place.join("go"), "").expect("go");
                    let asked = std::time::Instant::now();
                    while !self.has_ended() {
                        assert!(asked.elapsed() < Duration::from_mins(1), "make goes on");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    ended = true;
                }
                std::task::Poll::Pending
            }))
        }
    }

    /// The deadline has passed when the runner looks, and the child has ended by
    /// itself before that: it keeps its status and was stopped by nobody.
    #[cfg(unix)]
    #[test]
    fn a_child_that_ended_as_its_deadline_passed_did_not_time_out() {
        let place = tempfile::tempdir().expect("place"); // lint-tempfile-dir: ok a test's own directory
        let recipe = "echo $$PPID >child; while ! test -e go; do sleep 0.02; done; test ! -e fails";
        for (fails, code) in [(false, 0), (true, 2)] {
            for name in ["child", "go"] {
                let _none_yet = std::fs::remove_file(place.path().join(name));
            }
            if fails {
                std::fs::write(place.path().join("fails"), "").expect("fails");
            }
            let limit = Duration::from_mins(1);
            let at_the_limit = EndsAtTheLimit {
                place: place.path().to_path_buf(),
                limit,
            };
            let call = sunk(place.path(), recipe, limit, at_the_limit);
            // This clock stands still, and moves to the deadline once the runner
            // has nothing left to do but wait for `make`.
            let runtime = LarchRuntime::current_thread().expect("runtime");
            let end = runtime.block_on(async {
                time::pause();
                call.await
            });
            // The deadline may leave no time to read the last of the output.
            let (kind, output) = match &end {
                Ok(output) => (None, Some(output)),
                Err(error) => (Some(error.kind()), error.output()),
            };
            assert_ne!(kind, Some(ProcessErrorKind::TimedOut), "{end:?}");
            let status = output.expect("the status").status();
            assert_eq!(status.code(), Some(code), "{end:?}");
        }
    }

    /// A process that a program left behind in a session of its own, with its
    /// output. Nobody stops it but this.
    #[cfg(unix)]
    struct LeftBehind<'a>(&'a Path);

    #[cfg(unix)]
    impl LeftBehind<'_> {
        /// Starts it as the Perl program `then`. `child` names `make` once the
        /// process has lost its parent.
        fn recipe(then: &str, last: &str) -> String {
            format!(
                "echo said; (perl -MPOSIX -e '$$| = 1; POSIX::setsid() > 0 or die; open(F, \">pid\") or die; print F \"$$$$\\n\"; close F; {then}' &); while ! test -s pid; do sleep 0.02; done; echo $$PPID >child; {last}"
            )
        }

        fn number(&self, name: &str) -> Option<nix::unistd::Pid> {
            let text = std::fs::read_to_string(self.0.join(name)).ok()?;
            let number = text.strip_suffix('\n')?.parse().expect("process ID");
            Some(nix::unistd::Pid::from_raw(number))
        }

        fn lives(&self, name: &str) -> Option<bool> {
            let number = self.number(name)?;
            Some(nix::sys::signal::kill(number, None) != Err(nix::errno::Errno::ESRCH))
        }
    }

    #[cfg(unix)]
    impl Drop for LeftBehind<'_> {
        fn drop(&mut self) {
            if let Some(number) = self.number("pid") {
                let _ = nix::sys::signal::kill(number, nix::sys::signal::Signal::SIGKILL);
            }
        }
    }

    /// Cancels `call` once `ready`, and gives its end with the time that it took.
    #[cfg(unix)]
    fn cancelled_when(
        ready: impl Fn() -> bool,
        cancellation: &Cancellation,
        call: impl Future<Output = Result<ProcessOutput, ProcessError>>,
    ) -> (ProcessError, Duration) {
        LarchRuntime::new().expect("runtime").block_on(async {
            tokio::pin!(call);
            let started = time::timeout(Duration::from_mins(1), async {
                while !ready() {
                    time::sleep(Duration::from_millis(5)).await;
                }
            });
            let started = tokio::select! {
                early = &mut call => panic!("ended before the stop: {early:?}"),
                started = started => started,
            };
            cancellation.cancel();
            let since = std::time::Instant::now();
            let error = call.await.expect_err("stopped");
            started.expect("the program gets there");
            (error, since.elapsed())
        })
    }

    /// Something left behind can hold the output open. A stop ends the call all
    /// the same, whether the program still runs or has ended, and never says
    /// that it did not run.
    #[cfg(unix)]
    #[test]
    fn a_stop_ends_a_call_whose_output_something_else_holds_open() {
        const LIMIT: Duration = Duration::from_mins(5);
        for (runs_on, sinks) in [(true, false), (true, true), (false, false), (false, true)] {
            let place = tempfile::tempdir().expect("place"); // lint-tempfile-dir: ok a test's own directory
            let left = LeftBehind(place.path());
            let last = if runs_on { "exec sleep 600" } else { "exit 0" };
            let recipe = LeftBehind::recipe("sleep 600", last);
            let cancellation = Cancellation::new();
            let stop = cancellation.clone();
            let call = async {
                if sinks {
                    sunk(place.path(), &recipe, LIMIT, stop).await
                } else {
                    let request = made(
                        place.path(),
                        &recipe,
                        LIMIT,
                        Duration::from_millis(50),
                        4096,
                    );
                    TokioProcessRunner::default().run(request, &stop).await
                }
            };
            let ready = || left.lives("child") == Some(runs_on);
            let (error, took) = cancelled_when(ready, &cancellation, call);
            let what = format!("runs on: {runs_on}, sinks: {sinks}, {took:?}: {error:?}");
            assert_eq!(left.lives("pid"), Some(true), "{what}");
            assert_eq!(error.kind(), ProcessErrorKind::Cancelled, "{what}");
            assert!(!error.never_started(), "{what}");
            let output = error.output().expect("the status");
            assert_eq!(output.status().success(), !runs_on, "{what}");
            assert!(
                output.stdout_truncated() && output.stderr_truncated(),
                "{what}"
            );
            // What it had said is kept.
            let said: &[u8] = if sinks { b"" } else { b"said\n" };
            assert_eq!(output.stdout(), said, "{what}");
            assert!(took < LIMIT / 5, "{what}");
        }
    }

    /// A time limit keeps what was said as a stop does, whether the program still runs
    /// or has ended.
    #[cfg(unix)]
    #[test]
    fn a_time_limit_keeps_the_output_that_came_before_it() {
        for runs_on in [true, false] {
            let place = tempfile::tempdir().expect("place"); // lint-tempfile-dir: ok a test's own directory
            let left = LeftBehind(place.path());
            let last = if runs_on { "exec sleep 600" } else { "exit 0" };
            let recipe = LeftBehind::recipe("sleep 600", last);
            let limit = Duration::from_mins(10);
            let grace = Duration::from_millis(50);
            let request = made(place.path(), &recipe, limit, grace, 4096);
            let cancellation = Cancellation::new();
            let runner = TokioProcessRunner::default();
            let at = place.path().to_owned();
            let ready = move || {
                let left = std::mem::ManuallyDrop::new(LeftBehind(&at));
                left.lives("child") == Some(runs_on)
            };
            let error = run_past_limit(limit, ready, runner.run(request, &cancellation))
                .expect_err("the limit");
            assert_eq!(left.lives("pid"), Some(true), "{error:?}");
            assert_eq!(error.kind(), ProcessErrorKind::TimedOut, "{error:?}");
            let output = error.output().expect("the output");
            assert_eq!(output.stdout(), b"said\n", "{error:?}");
            assert!(output.stdout_truncated(), "{error:?}");
            assert_eq!(output.status().success(), !runs_on, "{error:?}");
        }
    }

    /// What is in the pipe when the wait is given up is read, and no more is waited for.
    #[test]
    fn the_last_read_takes_what_is_there() {
        LarchRuntime::new().expect("runtime").block_on(async {
            let (mut said, output) = tokio::io::duplex(64);
            said.write_all(b"a turn\n").await.expect("said");
            let read = capture_stream(output, 64, None, std::future::ready(())).await;
            let read = read.expect("the output");
            assert_eq!(read.bytes, b"a turn\n");
            assert!(read.truncated);
        });
    }

    /// Output that ends within the grace after the stop is kept whole.
    #[cfg(unix)]
    #[test]
    fn a_stopped_call_keeps_the_output_that_comes_soon_after() {
        let place = tempfile::tempdir().expect("place"); // lint-tempfile-dir: ok a test's own directory
        let left = LeftBehind(place.path());
        // It ends a moment after `make`, and by itself.
        let then = "select(undef, undef, undef, 0.02) until -s \"child\"; open(F, \"child\"); my $$child = <F>; select(undef, undef, undef, 0.02) while kill(0, $$child); select(undef, undef, undef, 0.2); unlink(\"pid\"); print \"late\\n\"";
        let recipe = LeftBehind::recipe(then, "exec sleep 600");
        let grace = Duration::from_mins(1);
        let request = made(place.path(), &recipe, Duration::from_mins(5), grace, 4096);
        let cancellation = Cancellation::new();
        let stop = cancellation.clone();
        let runner = TokioProcessRunner::default();
        let ready = || left.lives("child") == Some(true);
        let (error, took) = cancelled_when(ready, &cancellation, runner.run(request, &stop));
        assert_eq!(error.kind(), ProcessErrorKind::Cancelled, "{error:?}");
        let output = error.output().expect("the output");
        assert_eq!(output.stdout(), b"said\nlate\n");
        assert!(!output.stdout_truncated() && !output.stderr_truncated());
        assert!(!output.status().success());
        assert!(took < grace, "{took:?}");
    }

    /// A deadline that stops the child is a time-out. One that only ends the
    /// wait for the output of a child that has ended by itself is not.
    #[cfg(unix)]
    #[test]
    fn a_deadline_past_the_childs_own_end_is_a_capture_failure_with_its_status() {
        let place = tempfile::tempdir().expect("place"); // lint-tempfile-dir: ok a test's own directory
        // In a session of its own, the holder of the pipes outlives its group.
        let recipe = "echo $$PPID >child; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">pid\"); print F $$$$; close F; sleep 60' & while ! test -s pid; do sleep 0.02; done";
        // The deadline passes once the runner has reaped `make`, and so has its
        // status: until then the process ID exists, at least as a zombie's.
        let child = place.path().join("child");
        let reaped = move || {
            std::fs::read_to_string(&child)
                .ok()
                .and_then(|text| text.strip_suffix('\n')?.parse().ok())
                .is_some_and(|pid| {
                    let make = nix::unistd::Pid::from_raw(pid);
                    nix::sys::signal::kill(make, None) == Err(nix::errno::Errno::ESRCH)
                })
        };
        let deadline = Duration::from_mins(10);
        let error = run_past_limit(
            deadline,
            reaped,
            sunk(place.path(), recipe, deadline, Cancellation::new()),
        )
        .expect_err("no whole output");
        let pid = std::fs::read_to_string(place.path().join("pid")).expect("pid");
        let pid = nix::unistd::Pid::from_raw(pid.parse().expect("pid"));
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).expect("holder");
        assert_eq!(error.kind(), ProcessErrorKind::Capture, "{error:?}");
        let output = error.output().expect("the status");
        assert_eq!(output.status().code(), Some(0));
        assert!(output.stdout_truncated() && output.stderr_truncated());
        let stopped = sunk(
            place.path(),
            "exec sleep 60",
            Duration::from_millis(500),
            Cancellation::new(),
        );
        let error = LarchRuntime::new()
            .expect("runtime")
            .block_on(stopped)
            .expect_err("stopped");
        assert_eq!(error.kind(), ProcessErrorKind::TimedOut, "{error:?}");
    }

    #[test]
    fn executable_allowlist_contains_only_approved_typed_processes() {
        let allowed = [
            ExternalProgram::Vendor(VendorProgram::Claude),
            ExternalProgram::Vendor(VendorProgram::Codex),
            ExternalProgram::Vendor(VendorProgram::Cursor),
            ExternalProgram::Scanner(ScannerProgram::gitleaks("/tmp/gitleaks")),
            ExternalProgram::Git(GitCliOperation::Version),
            ExternalProgram::GitHub(GitHubCliOperation::AuthToken),
            ExternalProgram::GitLab(GitLabCliOperation::ConfigGetToken),
            ExternalProgram::HostUtility(HostUtilityProgram::Lsof),
        ];
        assert_eq!(allowed.len(), 8);
        assert!(allowed.iter().all(|program| !program.reason().is_empty()));
        assert!(
            allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("gh")))
        );
        assert!(
            !allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("gcloud")))
        );
        let inherited: Vec<&str> = ChildEnvironment::production()
            .map(ChildEnvironment::name)
            .collect();
        assert!(!inherited.contains(&"LARCH_GH_TOKEN"));
        assert!(!inherited.contains(&"GH_TOKEN"));
        assert!(!inherited.contains(&"GITHUB_TOKEN"));
        assert!(!inherited.contains(&"GITLAB_TOKEN"));
        assert!(!inherited.contains(&"GITLAB_ACCESS_TOKEN"));
        assert!(!inherited.contains(&"OAUTH_TOKEN"));
        assert!(
            allowed
                .iter()
                .any(|program| matches!(program.executable().to_str(), Some("glab")))
        );
        assert!(!inherited.contains(&"GOOGLE_APPLICATION_CREDENTIALS"));
        assert!(!inherited.contains(&"OPENAI_API_KEY"));
        assert!(!inherited.contains(&"CURSOR_CONFIG_DIR"));
    }

    #[test]
    #[allow(unexpected_cfgs)] // `cargo llvm-cov` supplies the coverage-only test cfg.
    fn only_a_build_for_coverage_tells_a_child_where_profiles_go() {
        let program = ExternalProgram::HostUtility(HostUtilityProgram::Lsof);
        let request = ProcessRequest::new(
            program,
            [""; 0],
            "/".into(),
            Duration::from_secs(1),
            Duration::from_secs(1),
            NonZeroUsize::MIN,
        )
        .expect("request");
        let mut command = Command::new("never started"); // lint-subprocess-via-runner: ok test only reads the environment that a child would get
        inherit_environment(&mut command, &request);
        let given = command
            .as_std()
            .get_envs()
            .find(|(name, _)| *name == larch_env::LLVM_PROFILE_FILE)
            .and_then(|(_, value)| value.map(OsStr::to_owned));
        let own = env::var_os(larch_env::LLVM_PROFILE_FILE);
        assert_eq!(given, own.filter(|_| cfg!(coverage)));
    }

    #[test]
    fn open_file_probe_is_typed_and_fails_closed() {
        let runtime = LarchRuntime::new().expect("runtime");
        let cwd = std::env::current_dir().expect("cwd");
        let path = cwd.join("index.lock");
        let other_pid = std::process::id().saturating_add(1);
        let runner = FakeProcessRunner::new([
            Ok(ProcessOutputBuilder::success()
                .stdout(format!("{other_pid}\n").into_bytes())
                .build()),
            Ok(ProcessOutputBuilder::failure(1).build()),
            Ok(ProcessOutputBuilder::failure(1)
                .stderr(b"probe warning".to_vec())
                .build()),
            // Ended by a signal, and with a code that `lsof` doesn't document.
            Ok(ProcessOutput::new(
                ProcessStatus::new(false, None),
                Vec::new(),
                Vec::new(),
                false,
                false,
            )),
            Ok(ProcessOutputBuilder::failure(2).build()),
        ]);

        let held = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));
        let absent = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));
        let unverifiable = runtime.block_on(probe_open_file_holder(
            &runner,
            &path,
            &cwd,
            &NeverCancelled,
        ));

        assert_eq!(held, OpenFileHolderStatus::Held);
        assert_eq!(absent, OpenFileHolderStatus::Absent);
        assert_eq!(unverifiable, OpenFileHolderStatus::Unverifiable);
        for _ in 0..2 {
            let ended = runtime.block_on(probe_open_file_holder(
                &runner,
                &path,
                &cwd,
                &NeverCancelled,
            ));
            assert_eq!(ended, OpenFileHolderStatus::Unverifiable);
        }
        let requests = runner.requests();
        assert_eq!(requests[0].program().operation(), "host.open-file-probe");
        assert_eq!(requests[0].arguments()[..2], ["-t", "--"]);
    }

    /// It runs in a process of its own. A program that another test starts beside
    /// it holds copies of all open files for a moment, before it becomes that
    /// program, and is then rightly found.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_kernel_tells_whether_another_process_has_a_file_open() {
        const ALONE: &str = "LARCH_TEST_HOLDER_ALONE";
        let Some(ran) = std::env::var_os(ALONE) else {
            let temp = tempfile::tempdir().expect("temp");
            let ran = temp.path().join("ran");
            let name = std::thread::current().name().expect("name").to_owned();
            let status = std::process::Command::new(std::env::current_exe().expect("test binary")) // lint-subprocess-via-runner: ok test-only child, in which no other test starts a program
                .args(["--exact", &name, "--nocapture"])
                .env(ALONE, &ran)
                .status()
                .expect("a process of its own");
            assert!(status.success(), "{status}");
            assert!(ran.exists(), "no test {name} ran");
            return;
        };
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("index.lock");
        let runtime = LarchRuntime::new().expect("runtime");
        let cancellation = Cancellation::new();
        // Only ends a test that hangs. The kernel looks at every process, which
        // took over a second on a busy machine: larch's own limit of three
        // could pass. What a passed limit means is the next test's subject.
        let hangs = Duration::from_mins(5);
        let probe = || runtime.block_on(darwin_holder_within(hangs, &path, &cancellation));
        // No file, so there is no search that could take long.
        assert_eq!(
            runtime.block_on(probe_open_file_holder_in_kernel(&path, &cancellation)),
            Some(OpenFileHolderStatus::Unverifiable)
        );
        let file = std::fs::File::create(&path).expect("file");
        assert_eq!(probe(), OpenFileHolderStatus::Absent);
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the test needs a real process that holds a file or a folder
            .arg("600")
            .stdin(file)
            .spawn()
            .expect("sleep");
        let held = probe();
        child.kill().expect("kill");
        child.wait().expect("wait");
        assert_eq!(held, OpenFileHolderStatus::Held);
        assert_eq!(probe(), OpenFileHolderStatus::Absent);

        let target = temp.path().join("target");
        std::fs::rename(&path, &target).expect("rename");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        assert_eq!(probe(), OpenFileHolderStatus::Unverifiable);
        std::fs::remove_file(&path).expect("remove");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).expect("fifo");
        assert_eq!(probe(), OpenFileHolderStatus::Unverifiable);
        // A file of another account, unless this one is root.
        let others = Path::new("/private/etc/hosts");
        if !nix::unistd::geteuid().is_root() {
            let status = runtime.block_on(probe_open_file_holder_in_kernel(others, &cancellation));
            assert_eq!(status, Some(OpenFileHolderStatus::Unverifiable));
        }
        std::fs::write(ran, "").expect("ran");
    }

    /// The kernel's search by path misses a process that closes a file while it
    /// is looked at: about every fifth search on the first Mac that showed it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_holder_that_closes_other_files_meanwhile_is_found() {
        struct Ended(std::process::Child);
        impl Drop for Ended {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temp = tempfile::tempdir().expect("temp");
        let path = temp.path().join("index.lock");
        let file = std::fs::File::create(&path).expect("file");
        // Its lock is file 9, and the files it opens and closes come before it.
        // It ends by itself after a while, should this test be killed.
        let script =
            "exec 9<&0 0</dev/null; echo up; while [ $SECONDS -lt 600 ]; do : < /dev/null; done";
        let mut child = Ended(
            std::process::Command::new("/bin/bash") // lint-subprocess-via-runner: ok the test needs a real process that holds a file or a folder
                .args(["-c", script])
                .stdin(file)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("bash"),
        );
        let mut up = [0; 3];
        std::io::Read::read_exact(child.0.stdout.as_mut().expect("stdout"), &mut up).expect("up");
        let held: Vec<_> = (0..40)
            .map(|_| darwin_open_file_holder(&path, || false))
            .collect();
        assert_eq!(held, [OpenFileHolderStatus::Held; 40]);
        drop(child);

        // The same for this process, which must find itself.
        let (over, is_over) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                while is_over.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                    let files = [(); 8].map(|()| std::fs::File::open("/dev/null"));
                    drop(files);
                }
            });
            // Its end, a panic too, ends the thread.
            let _over = over;
            for _ in 0..10 {
                // A program that another test starts may hold a copy for a moment.
                let status = darwin_open_file_holder(&path, || false);
                assert_ne!(status, OpenFileHolderStatus::Unverifiable);
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_list_of_processes_without_room_left_is_asked_for_again() {
        let lists = std::cell::Cell::new(0);
        let list = |room| {
            lists.set(lists.get() + 1);
            let mut pids = Vec::with_capacity(room);
            pids.extend([1, 2, 3]);
            Some(pids)
        };
        let whole = darwin_whole_list(|| list(if lists.get() < 2 { 3 } else { 4 }));
        assert_eq!((whole, lists.get()), (Some(vec![1, 2, 3]), 3));
        assert_eq!(darwin_whole_list(|| list(3)), None);
        // `libproc` hands on the room it asked for.
        let filter = libproc::processes::ProcFilter::All;
        let pids = darwin_whole_list(|| libproc::processes::pids_by_type(filter).ok());
        assert!(pids.expect("a list").contains(&std::process::id()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_unread_process_is_read_again_until_it_leaves_the_accounts_list() {
        let own = std::process::id();
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the test asks the kernel about a real process
            .arg("600")
            .spawn()
            .expect("sleep");
        let other = child.id();
        let calls = std::cell::Cell::new(0);
        let nth = || {
            calls.set(calls.get() + 1);
            calls.get()
        };
        // Unread in the first list, and in two of the account's own.
        let later = darwin_read_listed(
            vec![own, other],
            || Some(vec![own, other]),
            |pid| (u32::try_from(pid) == Ok(own) || nth() > 3).then_some(pid),
        );
        calls.set(0);
        let left = darwin_read_listed(
            vec![own, other],
            || {
                Some(if nth() > 2 {
                    vec![own]
                } else {
                    vec![own, other]
                })
            },
            |pid| (u32::try_from(pid) == Ok(own)).then_some(pid),
        );
        // Another one that starts meanwhile and can't be read, for which this
        // one's parent stands, holds nothing up.
        let parent = std::os::unix::process::parent_id();
        calls.set(0);
        let started = darwin_read_listed(
            vec![own, other],
            || match nth() {
                1 => Some(vec![own, other]),
                2 => Some(vec![own, other, parent]),
                _ => Some(vec![own, parent]),
            },
            |pid| (u32::try_from(pid) == Ok(own)).then_some(pid),
        );
        child.kill().expect("kill");
        child.wait().expect("wait");
        let pids = |found: Option<Vec<(u32, i32)>>| -> std::collections::BTreeSet<u32> {
            found
                .expect("a scan")
                .into_iter()
                .map(|(pid, _)| pid)
                .collect()
        };
        assert_eq!(pids(later), [own, other].into());
        assert_eq!(pids(started), [own].into());
        assert_eq!(
            pids(left),
            [own].into(),
            "one that became another account's"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_missing_from_the_first_list_is_read() {
        let own = std::process::id();
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the test asks the kernel about a real process
            .arg("600")
            .spawn()
            .expect("sleep");
        let other = child.id();
        let read = darwin_read_listed(vec![own], || Some(vec![own, other]), Some);
        let unread = darwin_read_listed(
            vec![own],
            || Some(vec![own, other]),
            |pid| (u32::try_from(pid) == Ok(own)).then_some(pid),
        );
        child.kill().expect("kill");
        child.wait().expect("wait");
        let pids: Vec<_> = read
            .expect("a scan")
            .into_iter()
            .map(|(pid, _)| pid)
            .collect();
        assert!(pids.len() == 2 && pids.contains(&other), "{pids:?}");
        assert_eq!(unread, None, "one that runs and can't be read");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_without_open_files_can_be_read() {
        let mut child = std::process::Command::new("/bin/bash") // lint-subprocess-via-runner: ok the test asks the kernel about a real process
            .args([
                "-c",
                "i=3; while [ $i -lt 256 ]; do eval \"exec $i>&-\"; i=$((i + 1)); done; exec 0<&- 1>&- 2>&- /bin/sleep 600",
            ])
            .spawn()
            .expect("bash");
        let pid = i32::try_from(child.id()).expect("pid");
        let start = std::time::Instant::now();
        let mut open = None;
        // Only ends a test that hangs: the shell has files open at first.
        while start.elapsed() < Duration::from_mins(5) {
            open = darwin_descriptors(pid).map(|files| files.len());
            if open == Some(0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().expect("kill");
        child.wait().expect("wait");
        assert_eq!(open, Some(0));
    }

    #[test]
    fn a_holder_search_cancelled_or_past_its_limit_is_unverifiable() {
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let cancelled = Cancellation::new();
        cancelled.cancel();
        let status = runtime.block_on(bounded_holder_search(
            &cancelled,
            Duration::from_secs(60),
            || OpenFileHolderStatus::Absent,
        ));
        assert_eq!(status, OpenFileHolderStatus::Unverifiable);

        let (release, released) = std::sync::mpsc::channel::<()>();
        let status = runtime.block_on(bounded_holder_search(
            &Cancellation::new(),
            Duration::from_millis(10),
            move || {
                let _ = released.recv();
                OpenFileHolderStatus::Absent
            },
        ));
        drop(release);
        assert_eq!(status, OpenFileHolderStatus::Unverifiable);

        let status = runtime.block_on(bounded_holder_search(
            &Cancellation::new(),
            Duration::from_secs(60),
            || OpenFileHolderStatus::Absent,
        ));
        assert_eq!(status, OpenFileHolderStatus::Absent);
    }

    #[test]
    fn working_directories_are_of_other_processes_and_follow_them() {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().canonicalize().expect("real path");
        let works_in = || {
            probe_working_directories()
                .map(|paths| paths.iter().filter(|path| **path == dir).count())
        };
        assert_eq!(works_in(), Some(0));
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the test needs a real process that holds a file or a folder
            .arg("600")
            .current_dir(&dir)
            .spawn()
            .expect("sleep");
        let working = works_in();
        child.kill().expect("kill");
        child.wait().expect("wait");
        assert_eq!(working, Some(1));
        assert_eq!(works_in(), Some(0));
    }

    /// #10567: what the kernel tells of a directory, its path and its number.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_shortened_path_is_told_by_the_directory_it_leads_to() {
        use std::os::unix::fs::MetadataExt as _;

        let temp = tempfile::tempdir().expect("temp");
        let top = temp.path().canonicalize().expect("real path");
        let own = top.join("clone/usr/lib");
        std::fs::create_dir_all(&own).expect("folder");
        let at = own.metadata().expect("folder");
        // As the kernel gives it.
        let device = u32::try_from(at.dev() & u64::from(u32::MAX)).expect("32 bits");
        let leads = |path: &Path| darwin_leads_to(path, device, at.ino());
        assert!(leads(&own));
        // The end of the path alone, which leads to another one or nowhere.
        assert!(!leads(Path::new("/usr/lib")));
        assert!(!leads(Path::new("/usr/lib/no-such-directory")));
        // One that was deleted, also when its path has a new one.
        std::fs::remove_dir(&own).expect("folder");
        assert!(leads(&own));
        std::fs::create_dir(&own).expect("folder");
        let now = own.metadata().expect("folder").ino();
        assert!(now == at.ino() || leads(&own));
    }

    /// #10403: `stat` gives a number with the high bit set as a negative one.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_device_with_the_high_bit_set_is_the_same_in_both_forms() {
        let stat = |device: i32| i64::from(device).cast_unsigned();
        for device in [0x0100_000f, i32::MIN + 5, -1] {
            assert!(super::darwin_same_device(
                device.cast_unsigned(),
                stat(device)
            ));
        }
        assert!(!super::darwin_same_device(5, stat(i32::MIN + 5)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_live_process_that_stays_unreadable_leaves_no_working_directories() {
        let temp = tempfile::tempdir().expect("temp");
        let dir = temp.path().canonicalize().expect("real path");
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the test needs a real process that holds a file or a folder
            .arg("600")
            .current_dir(&dir)
            .spawn()
            .expect("sleep");
        let pid = i32::try_from(child.id()).expect("pid");
        // The scan when the first `failures` reads of the child give `answer`.
        let scan = |failures: usize, answer: Option<&str>| {
            let reads = std::cell::Cell::new(0);
            darwin_working_directories(|read| {
                if read == pid {
                    reads.set(reads.get() + 1);
                    if reads.get() <= failures {
                        return answer.map(Into::into);
                    }
                }
                darwin_working_directory(read)
            })
        };
        // The kernel's own error, no path, and one without its first directories.
        let answers = [None, Some(""), Some("/no-such-directory-of-the-root/src")];
        let scans = answers.map(|answer| (scan(1, answer), scan(usize::MAX, answer)));
        child.kill().expect("kill");
        child.wait().expect("wait");
        for (answer, (once, always)) in answers.iter().zip(scans) {
            assert!(once.expect("read again").contains(&dir), "{answer:?}");
            assert_eq!(always, None, "{answer:?}");
        }
        assert!(scan(usize::MAX, None).is_some());
    }

    #[test]
    fn a_procfs_that_does_not_show_this_process_is_not_read() {
        let temp = tempfile::tempdir().expect("temp");
        let procfs = temp.path();
        assert_eq!(
            procfs_working_directories(procfs, |link| std::fs::read_link(link)),
            None
        );

        for (pid, cwd) in [("7", "/mine"), ("8", "/other")] {
            std::fs::create_dir(procfs.join(pid)).expect("process");
            std::os::unix::fs::symlink(cwd, procfs.join(pid).join("cwd")).expect("cwd");
        }
        assert_eq!(
            procfs_working_directories(procfs, |link| std::fs::read_link(link)),
            None
        );
        std::os::unix::fs::symlink("7", procfs.join("self")).expect("self");
        assert_eq!(
            procfs_working_directories(procfs, |link| std::fs::read_link(link)),
            Some(vec!["/other".into()])
        );
    }

    #[test]
    fn a_process_that_ends_during_the_scan_of_procfs_is_skipped() {
        let temp = tempfile::tempdir().expect("temp");
        let procfs = temp.path();
        for (pid, cwd) in [("7", "/mine"), ("8", "/ended"), ("9", "/other")] {
            std::fs::create_dir(procfs.join(pid)).expect("process");
            std::os::unix::fs::symlink(cwd, procfs.join(pid).join("cwd")).expect("cwd");
        }
        std::os::unix::fs::symlink("7", procfs.join("self")).expect("self");
        // The scan when the read of process 8 fails with `errno`.
        let scan = |errno| {
            procfs_working_directories(procfs, |link| {
                if link == procfs.join("8/cwd") {
                    return Err(std::io::Error::from_raw_os_error(errno));
                }
                std::fs::read_link(link)
            })
        };
        for skipped in [nix::libc::ESRCH, nix::libc::ENOENT, nix::libc::EACCES] {
            assert_eq!(scan(skipped), Some(vec!["/other".into()]), "{skipped}");
        }
        assert_eq!(scan(nix::libc::EIO), None);
    }

    #[test]
    fn process_journal_records_only_closed_fields_and_counts() {
        let observer = ProcessJournalObserver::new(
            Vec::new(),
            RunId::parse("run-process").expect("run ID"),
            TestClock::new(SystemTime::UNIX_EPOCH),
        );
        observer.observe(ProcessEvent::new(
            ProcessEventKind::Exited,
            "vendor.codex",
            Some(0),
            12,
            3,
        ));

        assert_eq!(observer.dropped_records(), 0);
        let bytes = observer
            .journal
            .into_inner()
            .expect("journal lock")
            .into_inner();
        let line = String::from_utf8(bytes).expect("JSONL UTF-8");
        assert!(line.contains(r#""event":"external-process""#));
        assert!(line.contains(r#""operation":"vendor.codex""#));
        assert!(line.contains(r#""stdout_bytes":"12""#));
    }
}
