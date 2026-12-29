//! The programs of a `review-cli` call, answered in the test's process
//! (#10059): the reviewer CLIs by the test, and git by what it once answered.

use crate::implement_epic_commands::review_cli::test_waits;
use larch_adapters::TokioProcessRunner;
use larch_core::{
    ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessError, ProcessErrorKind,
    ProcessFuture, ProcessOutput, ProcessRequest, ProcessStatus, VendorProgram,
};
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

/// What `git diff` said of the stored stack's `main` and `low`. No test that
/// is given it reads it: a test of what is staged runs the real git.
const DIFF: &str = "diff --git a/low.txt b/low.txt\nnew file mode 100644\n--- /dev/null\n+++ b/low.txt\n@@ -0,0 +1 @@\n+low.txt\n";

/// How a call of a program ended.
#[derive(Clone, Default)]
pub struct Reply {
    pub stdout: String,
    pub stderr: String,
    /// The exit status, `None` after a signal.
    pub code: Option<i32>,
    /// It never ended: only its call's time limit did that.
    pub overran: bool,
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

    /// Ended by a signal, with `why` on the error output.
    pub fn killed(why: &str) -> Self {
        Self {
            stderr: format!("{why}\n"),
            ..Self::default()
        }
    }
}

/// What a program was started with.
pub struct Called {
    pub arguments: Vec<String>,
    pub stdin: String,
    pub directory: PathBuf,
}

pub type Answering = Pin<Box<dyn Future<Output = Reply> + Send>>;
type Vendor = Arc<dyn Fn(Called) -> Answering + Send + Sync>;
type AnsweringGit = Box<dyn Fn(&Path, &str, &[String]) -> Reply + Send + Sync>;

/// A runner that starts nothing, but for what a test asks to be real.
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

/// What git answered to a command of a call. Checking out answers nothing, and
/// moves nothing here.
fn recorded(subcommand: &str, arguments: &[String]) -> Reply {
    match subcommand {
        "diff" if !arguments.iter().any(|argument| argument == "--numstat") => Reply::says(DIFF),
        "checkout" => Reply::says(""),
        _ => Reply::exits(128, &format!("fatal: no recorded answer: {arguments:?}")),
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
        let called = Called {
            arguments: request
                .arguments()
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect(),
            stdin: String::from_utf8_lossy(request.stdin()).into_owned(),
            directory: request.working_directory().to_path_buf(),
        };
        let name = match request.program() {
            ExternalProgram::Git(operation) => Err(operation.subcommand()),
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
                Err(subcommand) => match self.git.get() {
                    Some(git) => git(&called.directory, subcommand, &called.arguments),
                    None => recorded(subcommand, &called.arguments),
                },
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
            Ok(ProcessOutput::new(
                ProcessStatus::new(reply.code == Some(0), reply.code),
                stdout,
                stderr,
                stdout_cut,
                stderr_cut,
            ))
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
