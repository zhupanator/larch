//! One bounded, captured child launch, owned once.
//!
//! Several commands need the same shape: run one approved program from the
//! current working directory under an explicit deadline, capture both streams
//! up to a cap, and read the result back. Keeping the request construction and
//! the runtime here means a caller states only what is specific to its child.

use std::{
    env,
    ffi::OsString,
    io,
    num::NonZeroUsize,
    path::Path,
    process, // lint-subprocess-via-runner: ok only `process::exit`, which starts nothing
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    thread,
    time::{Duration, Instant},
};

use larch_adapters::{
    ProcessSinks, process_utility_request,
    runtime::{Cancellation, LarchRuntime, ShutdownOwner, ShutdownSignal, ShutdownSignals},
};
use larch_core::{
    ExternalProcessRunner as _, ExternalProgram, HostUtilityProgram, ProcessError,
    ProcessErrorKind, ProcessOutput, ProcessRequest,
};

use crate::programs::programs;

const HOST_UTILITY_SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
const HOST_UTILITY_OUTPUT_LIMIT: usize = 16 * 1024;

/// How long a stopped process waits for its children to be ended and reaped.
const SHUTDOWN_DRAIN: Duration = Duration::from_secs(10);
const SHUTDOWN_POLL: Duration = Duration::from_millis(20);

#[cfg(not(test))]
const fn shutdown_drain() -> Duration {
    SHUTDOWN_DRAIN
}

/// [`SHUTDOWN_DRAIN`], which a test may shorten in a process of its own.
#[cfg(test)]
fn shutdown_drain() -> Duration {
    env::var("LARCH_TEST_SHUTDOWN_DRAIN_MS")
        .ok()
        .and_then(|drain| drain.parse().ok())
        .map_or(SHUTDOWN_DRAIN, Duration::from_millis)
}

/// What a shutdown signal to this process has to end.
struct Shutdown {
    /// The children this process runs now, each by its own cancellation.
    children: Vec<Arc<Cancellation>>,
    /// The exit code of the signal that ends this process, once one does.
    exit_code: Option<u8>,
    /// The exit code this process ends with even then.
    kept: Option<u8>,
}

static SHUTDOWN: Mutex<Shutdown> = Mutex::new(Shutdown {
    children: Vec::new(),
    exit_code: None,
    kept: None,
});

/// The cancellation of one child, which a signal to this process also cancels.
///
/// A child leads its own process group, so a signal to this process's group
/// does not reach it. While the process has started any child this way, one
/// watcher answers a shutdown signal: it cancels each running child, waits for
/// their ends and exits as the signal would have made it. A command with a
/// signal handler of its own, a [`ShutdownOwner`], answers it instead.
pub struct ShutdownScope(Arc<Cancellation>);

impl ShutdownScope {
    /// Register one child. In a process that a signal is ending, the child is
    /// cancelled already, so the runner starts nothing.
    pub fn enter() -> Self {
        static WATCHER: OnceLock<()> = OnceLock::new();
        WATCHER.get_or_init(|| {
            let (ready, armed) = std::sync::mpsc::sync_channel(1);
            let _watcher = thread::spawn(move || exit_on_shutdown_signal(&ready));
            // Without a watcher the signal keeps its default effect.
            let _ = armed.recv_timeout(Duration::from_secs(1));
        });
        let cancellation = Arc::new(Cancellation::new());
        let mut shutdown = shutdown();
        if shutdown.exit_code.is_some() {
            cancellation.cancel();
        }
        shutdown.children.push(Arc::clone(&cancellation));
        drop(shutdown);
        Self(cancellation)
    }

    pub fn cancellation(&self) -> &Cancellation {
        &self.0
    }
}

impl Drop for ShutdownScope {
    fn drop(&mut self) {
        shutdown()
            .children
            .retain(|other| !Arc::ptr_eq(other, &self.0));
    }
}

/// The exit code of the shutdown signal that is ending this process, if any.
pub fn shutdown_exit_code() -> Option<u8> {
    shutdown().exit_code
}

/// End this process with `exit_code` also when a shutdown signal comes: the
/// status of its one child, which the signal's own must not hide. Call it as
/// soon as that status is known: the watcher waits only so long for the rest.
pub fn keep_exit_code(exit_code: u8) {
    shutdown().kept = Some(exit_code);
}

/// What this process exits with once a shutdown signal is ending it, if any.
pub fn final_exit_code() -> Option<u8> {
    let shutdown = shutdown();
    shutdown.exit_code.map(|code| shutdown.kept.unwrap_or(code))
}

fn shutdown() -> MutexGuard<'static, Shutdown> {
    SHUTDOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn exit_on_shutdown_signal(ready: &std::sync::mpsc::SyncSender<()>) {
    let Ok(runtime) = LarchRuntime::current_thread() else {
        return;
    };
    let signal = runtime.block_on(async {
        let mut signals = ShutdownSignals::catch()?;
        let _ = ready.try_send(());
        loop {
            let signal = signals.next().await?;
            if !ShutdownOwner::is_claimed() {
                return Ok::<_, std::io::Error>(signal);
            }
        }
    });
    let Ok(signal) = signal else { return };
    let exit_code = match signal {
        ShutdownSignal::Hangup => 129,
        ShutdownSignal::Interrupt => 130,
        ShutdownSignal::Terminate => 143,
    };
    shutdown().exit_code = Some(exit_code);
    let deadline = Instant::now() + shutdown_drain();
    while Instant::now() < deadline {
        let shutdown = shutdown();
        if shutdown.children.is_empty() {
            break;
        }
        for child in &shutdown.children {
            child.cancel();
        }
        drop(shutdown);
        thread::sleep(SHUTDOWN_POLL);
    }
    process::exit(i32::from(final_exit_code().unwrap_or(exit_code)));
}

/// Create a detached session, or accept a process group the shared runner
/// already assigned to this child.
///
/// # Errors
/// Returns the `setsid` error when the caller does not already lead its own
/// process group.
pub fn ensure_owned_process_group() -> Result<(), nix::errno::Errno> {
    match nix::unistd::setsid() {
        Ok(_) => Ok(()),
        Err(nix::errno::Errno::EPERM) if nix::unistd::getpgrp() == nix::unistd::getpid() => Ok(()),
        Err(error) => Err(error),
    }
}

/// Build one bounded, captured child request for an approved program.
///
/// # Errors
/// Returns a stable message when the working directory or the request itself
/// is unusable.
pub fn bounded_request(
    program: ExternalProgram,
    arguments: impl IntoIterator<Item = OsString>,
    timeout: Duration,
    shutdown_grace: Duration,
    output_limit: usize,
) -> Result<ProcessRequest, String> {
    let working_directory = env::current_dir().map_err(|error| error.to_string())?;
    ProcessRequest::new(
        program,
        arguments,
        working_directory,
        timeout,
        shutdown_grace,
        NonZeroUsize::new(output_limit).unwrap_or(NonZeroUsize::MIN),
    )
    .map_err(|error| error.to_string())
}

/// Build one bounded, captured child request in a caller-validated directory.
///
/// Runtime verification needs to execute against the consumer repository rather
/// than the larch checkout. The typed request still owns the executable,
/// deadline, output cap, and environment allowlist.
///
/// # Errors
/// Returns a stable message when the working directory or request is unusable.
pub fn bounded_request_in(
    program: ExternalProgram,
    arguments: impl IntoIterator<Item = OsString>,
    working_directory: &Path,
    timeout: Duration,
    shutdown_grace: Duration,
    output_limit: usize,
) -> Result<ProcessRequest, String> {
    ProcessRequest::new(
        program,
        arguments,
        working_directory.to_path_buf(),
        timeout,
        shutdown_grace,
        NonZeroUsize::new(output_limit).unwrap_or(NonZeroUsize::MIN),
    )
    .map_err(|error| error.to_string())
}

/// Run one bounded child request to completion and return its captured output.
///
/// # Errors
/// Returns a stable message when the runtime cannot start or the child fails
/// to run to completion.
pub fn run_bounded(request: ProcessRequest) -> Result<ProcessOutput, String> {
    run_bounded_detailed(request).map_err(|error| error.message().to_owned())
}

/// Keeps what a child writes, for the one who started it.
#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl io::Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Run one bounded child that can take hours. Its stderr goes to `watched` as it comes,
/// and only its stdout is in the output, whole.
///
/// # Errors
/// Returns the runner's stable message when the child does not complete.
pub fn run_watched(
    request: ProcessRequest,
    watched: Box<dyn io::Write + Send>,
) -> Result<ProcessOutput, String> {
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    let stdout = Kept::default();
    let sinks = ProcessSinks {
        stdout: Box::new(stdout.clone()),
        stderr: watched,
    };
    let scope = ShutdownScope::enter();
    let ended = runtime
        .block_on(programs().run_with_sinks(request, scope.cancellation(), sinks))
        .map_err(|error| error.message().to_owned())?;
    let stdout = std::mem::take(&mut *stdout.0.lock().unwrap_or_else(PoisonError::into_inner));
    let cut = ended.stdout_truncated();
    Ok(ProcessOutput::new(
        ended.status(),
        stdout,
        Vec::new(),
        cut,
        false,
    ))
}

/// Run one closed host-utility probe through the shared child owner.
///
/// # Errors
/// Returns a stable message when the request cannot be constructed or the
/// bounded probe cannot complete.
pub fn run_host_utility(
    program: HostUtilityProgram,
    arguments: impl IntoIterator<Item = OsString>,
    timeout: Duration,
) -> Result<ProcessOutput, String> {
    let request = process_utility_request(
        program,
        arguments,
        timeout,
        HOST_UTILITY_SHUTDOWN_GRACE,
        NonZeroUsize::new(HOST_UTILITY_OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN),
    )
    .map_err(|error| error.to_string())?;
    run_bounded(request)
}

/// Run one bounded child and keep the typed failure when it does not complete.
///
/// Callers that must tell a deadline from a missing executable — and that keep
/// whatever the child wrote before either — read the error kind and its
/// captured output instead of the collapsed message.
///
/// # Errors
/// Returns the runner's typed failure, including any partial captured output.
pub fn run_bounded_detailed(request: ProcessRequest) -> Result<ProcessOutput, ProcessError> {
    run_bounded_in(request, &ShutdownScope::enter())
}

/// Run one bounded child that the holder of `scope` can end too.
///
/// # Errors
/// Returns the same failures as [`run_bounded_detailed`].
pub fn run_bounded_in(
    request: ProcessRequest,
    scope: &ShutdownScope,
) -> Result<ProcessOutput, ProcessError> {
    let runtime = LarchRuntime::current_thread()
        .map_err(|error| ProcessError::new(ProcessErrorKind::Spawn, error.to_string(), None))?;
    let runner = programs();
    runtime.block_on(runner.run(request, scope.cancellation()))
}

#[cfg(test)]
mod tests {
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder};

    use super::*;
    use crate::programs::set_test_programs;

    #[test]
    fn a_watched_child_shows_its_stderr_and_gives_its_stdout() {
        set_test_programs(Arc::new(AnsweringRunner::new(|_| {
            Some(
                ProcessOutputBuilder::success()
                    .stdout("ACTION=merge\n")
                    .stderr("look\n")
                    .build(),
            )
        })));
        let request = process_utility_request(
            HostUtilityProgram::Make,
            [OsString::from("wait")],
            Duration::from_secs(20),
            HOST_UTILITY_SHUTDOWN_GRACE,
            NonZeroUsize::MIN,
        )
        .unwrap();
        let watched = Kept::default();
        let output = run_watched(request, Box::new(watched.clone())).unwrap();
        assert!(output.status().success());
        assert_eq!(output.stdout(), b"ACTION=merge\n");
        assert_eq!(*watched.0.lock().unwrap(), b"look\n");
    }
}
