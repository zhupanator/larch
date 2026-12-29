//! The programs of a `review-cli` call, answered in the test's process
//! (#10059): the reviewer CLIs by the test, and git by what it once answered.

use crate::implement_epic_commands::review_cli::test_waits;
use larch_adapters::TokioProcessRunner;
use larch_core::{
    ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessError, ProcessErrorKind,
    ProcessFuture, ProcessOutput, ProcessRequest, ProcessStatus, VendorProgram,
};
use larch_test_support::RecordedGit;
use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How a call of a program ended.
#[derive(Clone, Default)]
pub struct Reply {
    pub stdout: String,
    pub stderr: String,
    /// The exit status, `None` after a signal.
    pub code: Option<i32>,
    /// It never ended: only its call's time limit did that.
    pub overran: bool,
    /// It printed this and runs on until its call is stopped.
    pub runs_on: bool,
}

impl Reply {
    pub fn says(stdout: impl Into<String>) -> Self {
        Self {
            stdout: stdout.into(),
            code: Some(0),
            ..Self::default()
        }
    }

    /// Exit `code` with `why` on the error output.
    pub fn exits(code: i32, why: &str) -> Self {
        Self {
            stderr: format!("{why}\n"),
            code: Some(code),
            ..Self::default()
        }
    }

    /// Never ends: its call runs out of its time limit, at once.
    pub fn overruns() -> Self {
        Self {
            overran: true,
            ..Self::default()
        }
    }

    /// Prints `stdout` and runs on until its call is stopped.
    pub fn runs_on(stdout: String) -> Self {
        Self {
            runs_on: true,
            ..Self::says(stdout)
        }
    }

    /// Ended by a signal, with `why` on the error output.
    pub fn killed(why: &str) -> Self {
        Self {
            stderr: format!("{why}\n"),
            ..Self::default()
        }
    }
}

/// What a program was started with.
#[derive(Clone)]
pub struct Called {
    pub arguments: Vec<String>,
    pub stdin: String,
    pub directory: PathBuf,
    /// The variables that the call gives, sorted.
    pub environment: Vec<String>,
    /// Its process gets those alone, none of larch's own.
    pub given_only: bool,
}

pub type Answering = Pin<Box<dyn Future<Output = Reply> + Send>>;
type Vendor = Arc<dyn Fn(Called) -> Answering + Send + Sync>;
type AnsweringGit = Box<dyn Fn(&Path, &str, &[String]) -> Reply + Send + Sync>;

impl Called {
    fn by(request: &ProcessRequest) -> Self {
        Self {
            arguments: request
                .arguments()
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect(),
            stdin: String::from_utf8_lossy(request.stdin()).into_owned(),
            directory: request.working_directory().to_path_buf(),
            environment: {
                let mut given: Vec<_> = request
                    .environment()
                    .iter()
                    .map(|(name, value)| format!("{}={}", name.name(), value.to_string_lossy()))
                    .collect();
                given.sort();
                given
            },
            given_only: request.has_given_environment_only(),
        }
    }
}

/// A runner that starts nothing, but for what a test asks to be real. Git is
/// answered by what is asked, and moves the clone as it does ([`RecordedGit`]),
/// unless [`Programs::answer_git`] says otherwise.
#[derive(Default)]
pub struct Programs {
    vendors: Mutex<BTreeMap<&'static str, Vendor>>,
    git: OnceLock<AnsweringGit>,
    real_git: AtomicBool,
    no_git: AtomicBool,
    checked_out: AtomicBool,
    real_vendors: AtomicBool,
    /// The time limits that [`Reply::overruns`] ran out of.
    overrun: Mutex<Vec<Duration>>,
    real: TokioProcessRunner,
}

impl Programs {
    /// The program `name` answers with `then` from now on.
    pub fn answer<F: Future<Output = Reply> + Send + 'static>(
        &self,
        name: &'static str,
        then: impl Fn(Called) -> F + Send + Sync + 'static,
    ) {
        let vendor: Vendor = Arc::new(move |called| Box::pin(then(called)));
        self.vendors.lock().expect("vendors").insert(name, vendor);
    }

    /// Git answers with `then`, given its directory, subcommand and arguments.
    pub fn answer_git(
        &self,
        then: impl Fn(&Path, &str, &[String]) -> Reply + Send + Sync + 'static,
    ) {
        assert!(self.git.set(Box::new(then)).is_ok(), "git answers already");
    }

    /// The program `name` answers as it did, each time once `wait` is over,
    /// but gives a new Cursor chat at once.
    pub fn first<F: Future<Output = ()> + Send + 'static>(
        &self,
        name: &'static str,
        wait: impl Fn() -> F + Send + Sync + 'static,
    ) {
        let then = self.vendors.lock().expect("vendors")[name].clone();
        self.answer(name, move |called| {
            let creates = called.arguments.iter().any(|name| name == "create-chat");
            let (wait, then) = ((!creates).then(&wait), then.clone());
            async move {
                if let Some(wait) = wait {
                    wait.await;
                }
                then(called).await
            }
        });
    }

    /// Hand each call of the program `name` to `then`, with what it answers.
    pub fn watch(
        &self,
        name: &'static str,
        then: impl Fn(&Called, Reply) -> Reply + Send + Sync + 'static,
    ) {
        let before = self.vendors.lock().expect("vendors")[name].clone();
        let then = Arc::new(then);
        self.answer(name, move |called| {
            let (reply, then) = (before(called.clone()), then.clone());
            async move { then(&called, reply.await) }
        });
    }

    pub fn has(&self, name: &str) -> bool {
        self.vendors.lock().expect("vendors").contains_key(name)
    }

    /// The time limits that calls ran out of, in order.
    pub fn overrun(&self) -> Vec<Duration> {
        self.overrun.lock().expect("overrun").clone()
    }

    /// Whether a call asked git to check something out.
    pub fn checked_out(&self) -> bool {
        self.checked_out.load(Ordering::Relaxed)
    }

    /// Run the installed git: the test is of what git does.
    pub fn with_git(&self) {
        self.real_git.store(true, Ordering::Relaxed);
    }

    /// Refuse every git command: nothing here has a clone.
    pub fn without_git(self) -> Self {
        self.no_git.store(true, Ordering::Relaxed);
        self
    }

    /// Start the reviewer CLIs found on the call's `PATH`: the test is of
    /// processes.
    pub fn with_vendors(&self) {
        self.real_vendors.store(true, Ordering::Relaxed);
    }
}

impl ExternalProcessRunner for Programs {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        let real = match request.program() {
            ExternalProgram::Git(operation) => {
                assert!(
                    !self.no_git.load(Ordering::Relaxed),
                    "git {} {:?}",
                    operation.subcommand(),
                    request.arguments()
                );
                if operation.subcommand() == "checkout" {
                    self.checked_out.store(true, Ordering::Relaxed);
                }
                &self.real_git
            }
            _ => &self.real_vendors,
        };
        if real.load(Ordering::Relaxed) {
            return self.real.run(request, cancellation);
        }
        let called = Called::by(&request);
        let name = match request.program() {
            ExternalProgram::Git(operation) => {
                let Some(git) = self.git.get() else {
                    let git = RecordedGit::new("review_cli");
                    return Box::pin(async move { git.run(request, cancellation).await });
                };
                Err((git, operation.subcommand()))
            }
            ExternalProgram::Vendor(VendorProgram::Codex) => Ok("codex"),
            ExternalProgram::Vendor(VendorProgram::Claude) => Ok("claude"),
            ExternalProgram::Vendor(VendorProgram::Cursor) => Ok("cursor"),
            other => panic!("{:?} is no program of a call", other.executable()),
        };
        let vendor =
            name.map(|name: &str| self.vendors.lock().expect("vendors").get(name).cloned());
        Box::pin(async move {
            if cancellation.is_cancelled() {
                let kind = ProcessErrorKind::Cancelled;
                return Err(ProcessError::new(kind, "cancelled", None));
            }
            let reply = match vendor {
                Err((git, subcommand)) => git(&called.directory, subcommand, &called.arguments),
                Ok(None) => {
                    let kind = ProcessErrorKind::Spawn;
                    return Err(ProcessError::new(kind, "no such program", None));
                }
                Ok(Some(vendor)) => tokio::select! {
                    biased;
                    () = cancellation.cancelled() => {
                        let kind = ProcessErrorKind::Cancelled;
                        return Err(ProcessError::new(kind, "cancelled", None));
                    }
                    reply = vendor(called) => reply,
                    () = tokio::time::sleep(request.timeout()) => {
                        let kind = ProcessErrorKind::TimedOut;
                        return Err(ProcessError::new(kind, "timed out", None));
                    }
                },
            };
            if reply.overran {
                let limit = request.timeout();
                self.overrun.lock().expect("overrun").push(limit);
                let kind = ProcessErrorKind::TimedOut;
                return Err(ProcessError::new(kind, "timed out", None));
            }
            let limit = request.output_limit().get();
            let kept = |text: String| {
                let mut bytes = text.into_bytes();
                let cut = bytes.len() > limit;
                bytes.truncate(limit);
                (bytes, cut)
            };
            let ((stdout, stdout_cut), (stderr, stderr_cut)) =
                (kept(reply.stdout), kept(reply.stderr));
            let status = if reply.runs_on { None } else { reply.code };
            let output = ProcessOutput::new(
                ProcessStatus::new(status == Some(0), status),
                stdout,
                stderr,
                stdout_cut,
                stderr_cut,
            );
            if reply.runs_on {
                tokio::time::timeout(Duration::from_mins(1), cancellation.cancelled())
                    .await
                    .expect("nobody stopped the call");
                let kind = ProcessErrorKind::Cancelled;
                return Err(ProcessError::new(kind, "cancelled", Some(output)));
            }
            Ok(output)
        })
    }
}

/// Wait until `there`, as a program that looks for it again and again: for
/// ever if it stays away, so a test waits through [`until_seen`].
async fn until(there: impl Fn() -> bool) {
    while !there() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// [`until`], for an event that fails the test when it stays away.
pub async fn until_seen(event: &str, there: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_mins(1), until(there))
        .await
        .unwrap_or_else(|_| panic!("no {event}"));
}

/// Go on once another call of this thread waited for this one, since
/// `before` ([`test_waits`]).
pub async fn until_another_waits(before: u32) {
    until_seen("other call waits", || test_waits() > before).await;
}
