use std::{
    collections::VecDeque, ffi::OsString, future, path::PathBuf, sync::Mutex, time::Duration,
};

use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ProcessCancellation, ProcessError, ProcessErrorKind,
    ProcessFuture, ProcessOutput, ProcessRequest, ProcessStatus,
};

/// Builder for captured process results.
#[derive(Clone, Debug)]
pub struct ProcessOutputBuilder {
    code: Option<i32>,
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

impl ProcessOutputBuilder {
    /// Start with a successful empty exit.
    #[must_use]
    pub const fn success() -> Self {
        Self {
            code: Some(0),
            success: true,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        }
    }

    /// Start with a failed empty exit.
    #[must_use]
    pub const fn failure(code: i32) -> Self {
        Self {
            code: Some(code),
            success: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        }
    }

    /// Set stdout bytes.
    #[must_use]
    pub fn stdout(mut self, stdout: impl Into<Vec<u8>>) -> Self {
        self.stdout = stdout.into();
        self
    }

    /// Set stderr bytes.
    #[must_use]
    pub fn stderr(mut self, stderr: impl Into<Vec<u8>>) -> Self {
        self.stderr = stderr.into();
        self
    }

    /// Mark either captured stream as truncated.
    #[must_use]
    pub const fn truncated(mut self, stdout: bool, stderr: bool) -> Self {
        self.stdout_truncated = stdout;
        self.stderr_truncated = stderr;
        self
    }

    /// Build the typed output.
    #[must_use]
    pub fn build(self) -> ProcessOutput {
        ProcessOutput::new(
            ProcessStatus::new(self.success, self.code),
            self.stdout,
            self.stderr,
            self.stdout_truncated,
            self.stderr_truncated,
        )
    }
}

/// A queued fake that records requests and never starts a process.
#[derive(Debug, Default)]
pub struct FakeProcessRunner {
    responses: Mutex<VecDeque<Result<ProcessOutput, ProcessError>>>,
    requests: Mutex<Vec<ProcessRequest>>,
}

impl FakeProcessRunner {
    /// Queue responses in call order.
    #[must_use]
    pub fn new(responses: impl IntoIterator<Item = Result<ProcessOutput, ProcessError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        }
    }

    /// Return a snapshot of all received requests.
    ///
    /// # Panics
    /// Panics if another test thread poisoned the fixture lock.
    #[must_use]
    pub fn requests(&self) -> Vec<ProcessRequest> {
        self.requests
            .lock()
            .expect("fake process request lock poisoned")
            .clone()
    }
}

impl ExternalProcessRunner for FakeProcessRunner {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        self.requests
            .lock()
            .expect("fake process request lock poisoned")
            .push(request);
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ProcessError::new(
                    ProcessErrorKind::Cancelled,
                    "fake process cancelled",
                    None,
                ));
            }
            self.responses
                .lock()
                .expect("fake process response lock poisoned")
                .pop_front()
                .unwrap_or_else(|| {
                    Err(ProcessError::new(
                        ProcessErrorKind::Wait,
                        "fake process response queue exhausted",
                        None,
                    ))
                })
        })
    }
}

/// A command that larch asked an [`AnsweringRunner`] to run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AskedCommand {
    /// The program's name and all its arguments. One that isn't UTF-8 has its
    /// bytes escaped after a zero byte, which no argument has.
    pub words: Vec<String>,
    pub directory: PathBuf,
    /// What larch set besides the environment that each program gets.
    pub environment: Vec<(ChildEnvironment, OsString)>,
    pub stdin: Vec<u8>,
}

impl AskedCommand {
    /// What `git` ends with when [`crate::git_try`] carries out `arguments` in the
    /// command's folder.
    #[must_use]
    pub fn git(&self, arguments: &[&str]) -> ProcessOutput {
        match crate::git_try(&self.directory, arguments) {
            Ok(said) => ProcessOutputBuilder::success().stdout(said),
            Err(why) => ProcessOutputBuilder::failure(128).stderr(why),
        }
        .build()
    }

    /// The words, to match a whole command line.
    #[must_use]
    pub fn line(&self) -> Vec<&str> {
        self.words.iter().map(String::as_str).collect()
    }
}

type Answers = dyn Fn(&AskedCommand) -> Option<ProcessOutput> + Send + Sync;
type Picks = dyn Fn(&AskedCommand) -> bool + Send + Sync;

/// A runner that starts no program: a test gives the output of each command that
/// it expects, and does what the command would have done.
///
/// A test matches whole command lines, so a changed command is found. One that has
/// no answer fails the test with its line.
pub struct AnsweringRunner {
    answers: Box<Answers>,
    endless: Box<Picks>,
    asked: Mutex<Vec<AskedCommand>>,
}

impl AnsweringRunner {
    #[must_use]
    pub fn new(
        answers: impl Fn(&AskedCommand) -> Option<ProcessOutput> + Send + Sync + 'static,
    ) -> Self {
        Self {
            answers: Box::new(answers),
            endless: Box::new(|_| false),
            asked: Mutex::default(),
        }
    }

    /// A command that `picks` takes never ends by itself: whoever started it has to
    /// stop it. The test fails when nobody does within a minute.
    #[must_use]
    pub fn endless(
        mut self,
        picks: impl Fn(&AskedCommand) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.endless = Box::new(picks);
        self
    }

    /// A runner for a command that goes on from what `git` did: each line that a
    /// test lists is done by [`crate::git`], and no other line has an answer.
    ///
    /// `listed` gets the arguments without `git`. A failure exits with 128, as one
    /// of `git` does.
    #[must_use]
    pub fn git_in_process(listed: impl Fn(&[&str]) -> bool + Send + Sync + 'static) -> Self {
        Self::new(move |asked| {
            let ["git", arguments @ ..] = &asked.line()[..] else {
                return None;
            };
            listed(arguments).then(|| asked.git(arguments))
        })
    }

    /// All commands so far, in order.
    ///
    /// # Panics
    /// When another test thread poisoned the lock.
    #[must_use]
    pub fn asked(&self) -> Vec<AskedCommand> {
        self.asked.lock().expect("asked commands").clone()
    }
}

impl ExternalProcessRunner for AnsweringRunner {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        Box::pin(async move {
            let cancelled = || {
                let kind = ProcessErrorKind::Cancelled;
                Err(ProcessError::new(kind, "answered process cancelled", None))
            };
            if cancellation.is_cancelled() {
                return cancelled();
            }
            let program = request.program();
            let mut words = request.arguments().to_vec();
            program.append_fixed_arguments(&mut words);
            words.insert(0, program.executable().to_owned());
            let asked = AskedCommand {
                words: words
                    .iter()
                    .map(|word| {
                        word.to_str().map_or_else(
                            || format!("\0{}", word.as_encoded_bytes().escape_ascii()),
                            str::to_owned,
                        )
                    })
                    .collect(),
                directory: request.working_directory().to_owned(),
                environment: request.environment().to_vec(),
                stdin: request.stdin().to_vec(),
            };
            self.asked
                .lock()
                .expect("asked commands")
                .push(asked.clone());
            if (self.endless)(&asked) {
                let minute = Duration::from_mins(1);
                let stopped = tokio::time::timeout(minute, cancellation.cancelled()).await;
                assert!(
                    stopped.is_ok(),
                    "nobody stopped `{}`",
                    asked.words.join(" ")
                );
                return cancelled();
            }
            Ok((self.answers)(&asked).unwrap_or_else(|| {
                panic!(
                    "no answer for `{}` in {}",
                    asked.words.join(" "),
                    asked.directory.display()
                )
            }))
        })
    }
}

/// Cancellation fixture that remains pending.
#[derive(Clone, Copy, Debug, Default)]
pub struct NeverCancelled;

impl ProcessCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }

    fn cancelled(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(future::pending())
    }
}

#[cfg(test)]
mod tests {
    use std::{future::Future, num::NonZeroUsize, time::Duration};

    use larch_core::{
        ExternalProcessRunner, ExternalProgram, ProcessErrorKind, ProcessStatus, VendorProgram,
    };

    use super::{AnsweringRunner, FakeProcessRunner, NeverCancelled, ProcessOutputBuilder};
    use crate::TestWorkspace;

    fn request(workspace: &TestWorkspace, vendor: VendorProgram) -> larch_core::ProcessRequest {
        larch_core::ProcessRequest::new(
            ExternalProgram::Vendor(vendor),
            ["exec"],
            workspace.root().to_path_buf(),
            Duration::from_secs(1),
            Duration::from_millis(100),
            NonZeroUsize::new(1024).expect("non-zero output limit"),
        )
        .expect("process request")
    }

    #[test]
    fn fake_records_requests_and_returns_queued_bytes() {
        let workspace = TestWorkspace::new().expect("test workspace");
        let runner = FakeProcessRunner::new([Ok(ProcessOutputBuilder::success()
            .stdout(b"ok\n".to_vec())
            .build())]);
        let mut future =
            Box::pin(runner.run(request(&workspace, VendorProgram::Codex), &NeverCancelled));
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        let std::task::Poll::Ready(result) = future.as_mut().poll(&mut context) else {
            panic!("fake response should be ready");
        };

        assert_eq!(result.expect("fake output").stdout(), b"ok\n");
        assert_eq!(runner.requests().len(), 1);
    }

    fn ask(
        runner: &AnsweringRunner,
        workspace: &TestWorkspace,
    ) -> Result<larch_core::ProcessOutput, larch_core::ProcessError> {
        let mut future =
            Box::pin(runner.run(request(workspace, VendorProgram::Codex), &NeverCancelled));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let std::task::Poll::Ready(result) = future.as_mut().poll(&mut context) else {
            panic!("an answer should be ready");
        };
        result
    }

    #[test]
    fn a_command_is_answered_by_its_whole_line() {
        let workspace = TestWorkspace::new().expect("test workspace");
        let runner = AnsweringRunner::new(|asked| {
            matches!(asked.line()[..], ["codex", "exec"])
                .then(|| ProcessOutputBuilder::success().stdout("ok\n").build())
        });
        assert_eq!(ask(&runner, &workspace).expect("output").stdout(), b"ok\n");
        let asked = runner.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].directory, workspace.root());
    }

    #[test]
    #[should_panic(expected = "no answer for `codex exec` in ")]
    fn a_command_without_an_answer_fails_with_its_line() {
        let workspace = TestWorkspace::new().expect("test workspace");
        let _ = ask(&AnsweringRunner::new(|_| None), &workspace);
    }

    #[test]
    fn output_builder_preserves_failures_and_truncation() {
        let output = ProcessOutputBuilder::failure(17)
            .stderr(b"failed".to_vec())
            .truncated(false, true)
            .build();

        assert_eq!(output.status(), ProcessStatus::new(false, Some(17)));
        assert!(output.stderr_truncated());
    }

    #[test]
    fn exhausted_queue_fails_loudly() {
        let workspace = TestWorkspace::new().expect("test workspace");
        let runner = FakeProcessRunner::default();
        let mut future =
            Box::pin(runner.run(request(&workspace, VendorProgram::Claude), &NeverCancelled));
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        let std::task::Poll::Ready(result) = future.as_mut().poll(&mut context) else {
            panic!("fake error should be ready");
        };

        assert_eq!(
            result.expect_err("empty queue must fail").kind(),
            ProcessErrorKind::Wait
        );
    }
}
