//! What runs the programs that larch starts: the shared process runner, or in a
//! test what its thread was given (#10060, #10149).
use larch_adapters::{NoopProcessObserver, TokioProcessRunner};
use larch_core::ProcessObserver;
use std::sync::Arc;

#[cfg(not(test))]
pub type Programs = TokioProcessRunner;

/// The runner of the programs a command starts. A command that starts one on
/// another thread makes that one a [`handed_on`].
#[cfg(not(test))]
pub fn programs() -> Programs {
    programs_watched(None)
}

/// [`programs`], each of which `observer` is told of.
#[cfg(not(test))]
pub fn programs_watched(observer: Option<Arc<dyn ProcessObserver>>) -> Programs {
    TokioProcessRunner::new(observer.unwrap_or_else(|| Arc::new(NoopProcessObserver)))
}

/// What the thread that did `what` gave. A test's own panic goes on, so that
/// nothing takes it for an answer.
///
/// # Errors
/// The thread panicked.
pub fn joined<T>(result: std::thread::Result<T>, what: &str) -> Result<T, String> {
    result.map_err(|panic| {
        if cfg!(test) {
            std::panic::resume_unwind(panic);
        }
        format!("{what} panicked")
    })
}

/// `work` for another thread, which starts its programs and finds its jobs'
/// processes as this one does: outside a test every thread has the shared
/// runner and the machine's processes.
#[cfg(not(test))]
pub fn handed_on<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    work
}

#[cfg(test)]
pub use given::{
    Programs, handed_on, programs, programs_watched, set_test_programs, set_test_watchdog,
    with_test_programs,
};

#[cfg(test)]
mod given {
    use super::{
        super::binding::{set_test_forge, test_forge},
        super::bindings::{set_test_env, set_test_processes, test_env, test_processes},
        Arc, NoopProcessObserver, ProcessObserver, TokioProcessRunner,
    };
    use larch_adapters::{
        ConfinedPath, ProcessFileRouting, ProcessOutputRouting, ProcessSinks, ProcessStdinRouting,
        open_confined_read,
    };
    use larch_core::{
        ExternalProcessRunner, ProcessCancellation, ProcessError, ProcessErrorKind, ProcessFuture,
        ProcessOutput, ProcessRequest,
    };
    use std::io::{Read as _, Write};
    use std::{
        cell::RefCell,
        future::Future,
        pin::Pin,
        sync::atomic::{AtomicU32, Ordering},
        time::Duration,
    };

    pub type Programs = Given;

    /// A test's runner, or the shared one.
    pub struct Given {
        runner: Option<Arc<dyn ExternalProcessRunner>>,
        shared: TokioProcessRunner,
        watchdog: Option<Watchdog>,
    }

    /// The programs given exactly the time limit `limit` run out of it after
    /// `real`: a test that passes a limit need not wait it out.
    #[derive(Clone)]
    struct Watchdog {
        limit: Duration,
        real: Duration,
        ran_out: Arc<AtomicU32>,
    }

    thread_local! {
        static WATCHDOG: RefCell<Option<Watchdog>> = const { RefCell::new(None) };
        static GIVEN: RefCell<Option<Arc<dyn ExternalProcessRunner>>> =
            const { RefCell::new(None) };
    }

    /// `work` for another thread, which starts its programs, reads its
    /// environment, finds its jobs' processes and asks its forge as this one does.
    pub fn handed_on<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
        let runner = GIVEN.with_borrow(Clone::clone);
        let watchdog = WATCHDOG.with_borrow(Clone::clone);
        let environment = test_env();
        let processes = test_processes();
        let forge = test_forge();
        move || {
            GIVEN.set(runner);
            WATCHDOG.set(watchdog);
            set_test_env(environment);
            set_test_processes(processes);
            set_test_forge(forge);
            work()
        }
    }

    /// The commands of this thread start their programs through `runner`.
    pub fn set_test_programs(runner: Arc<dyn ExternalProcessRunner>) {
        GIVEN.set(Some(runner));
    }

    /// `call`, whose verbs start their programs through `runner`. Then, even
    /// after a panic, this thread's verbs start them as before.
    pub fn with_test_programs<T>(
        runner: Arc<dyn ExternalProcessRunner>,
        call: impl FnOnce() -> T,
    ) -> T {
        struct Before(Option<Arc<dyn ExternalProcessRunner>>);
        impl Drop for Before {
            fn drop(&mut self) {
                GIVEN.set(self.0.take());
            }
        }
        let _before = Before(GIVEN.replace(Some(runner)));
        call()
    }

    /// A program that this thread's verbs start with the time limit `limit`
    /// is stopped after `real` and has then run out of its limit; with
    /// `None`, each has its own limit again. Returns the count of those that
    /// ran out, which tells that they were given that limit.
    pub fn set_test_watchdog(limits: Option<(Duration, Duration)>) -> Arc<AtomicU32> {
        let ran_out = Arc::<AtomicU32>::default();
        WATCHDOG.set(limits.map(|(limit, real)| Watchdog {
            limit,
            real,
            ran_out: ran_out.clone(),
        }));
        ran_out
    }

    pub fn programs() -> Programs {
        programs_watched(None)
    }

    pub fn programs_watched(observer: Option<Arc<dyn ProcessObserver>>) -> Programs {
        let observer = observer.unwrap_or_else(|| Arc::new(NoopProcessObserver));
        Given {
            runner: GIVEN.with_borrow(Clone::clone),
            shared: TokioProcessRunner::new(observer),
            watchdog: WATCHDOG.with_borrow(Clone::clone),
        }
    }

    /// Write what a given runner answered where `routing` leads.
    fn route(routing: &ProcessFileRouting, output: &ProcessOutput) -> std::io::Result<()> {
        let write = |path: Option<&ConfinedPath>, bytes: &[u8]| {
            let Some(path) = path else { return Ok(()) };
            path.revalidate().map_err(std::io::Error::other)?;
            if path.path().is_symlink() {
                return Err(std::io::Error::other("the output file is a link"));
            }
            std::fs::write(path.path(), bytes)
        };
        match routing.output() {
            ProcessOutputRouting::Combined(path) => {
                write(Some(path), &[output.stdout(), output.stderr()].concat())
            }
            ProcessOutputRouting::Separate { stdout, stderr } => {
                write(Some(stdout), output.stdout())?;
                write(Some(stderr), output.stderr())
            }
            ProcessOutputRouting::Streams { stdout, stderr } => {
                write(stdout.as_ref(), output.stdout())?;
                write(stderr.as_ref(), output.stderr())
            }
            ProcessOutputRouting::Inherit => Ok(()),
        }
    }

    impl Given {
        /// Ask `runner`, whatever the thread was given.
        pub fn asking(runner: Arc<dyn ExternalProcessRunner>) -> Self {
            Self {
                runner: Some(runner),
                shared: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
                watchdog: None,
            }
        }

        fn runner(&self) -> &dyn ExternalProcessRunner {
            self.runner.as_deref().unwrap_or(&self.shared)
        }

        /// A program whose streams lead to files. A given runner is asked with
        /// the text of the input file, and its answer is written to the others.
        pub fn run_with_files<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
            routing: ProcessFileRouting,
        ) -> ProcessFuture<'a> {
            if self.runner.is_none() {
                return self.shared.run_with_files(request, cancellation, routing);
            }
            Box::pin(async move {
                let failed = |error: std::io::Error| {
                    ProcessError::new(ProcessErrorKind::Spawn, error.to_string(), None)
                };
                let request = match routing.stdin() {
                    ProcessStdinRouting::File(path) => {
                        let mut text = Vec::new();
                        open_confined_read(path)
                            .map_err(std::io::Error::other)
                            .and_then(|mut file| file.read_to_end(&mut text))
                            .map_err(failed)?;
                        request.with_stdin(text)
                    }
                    _ => request,
                };
                let output = self.run(request, cancellation).await?;
                route(&routing, &output).map_err(failed)?;
                let nothing = Vec::new;
                Ok(ProcessOutput::new(
                    output.status(),
                    nothing(),
                    nothing(),
                    false,
                    false,
                ))
            })
        }

        /// A program whose streams go to `sinks`, as a given runner's answer does.
        pub fn run_with_sinks<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
            mut sinks: ProcessSinks,
        ) -> ProcessFuture<'a> {
            if self.runner.is_none() {
                return self.shared.run_with_sinks(request, cancellation, sinks);
            }
            Box::pin(async move {
                let output = self.run(request, cancellation).await?;
                Ok(pour(&output, &mut sinks))
            })
        }
    }

    /// Write what a given runner answered to `sinks`. The output left has no bytes,
    /// and a stream of it is cut off when its sink refused some.
    fn pour(output: &ProcessOutput, sinks: &mut ProcessSinks) -> ProcessOutput {
        let said = |sink: &mut dyn Write, bytes| sink.write_all(bytes).and_then(|()| sink.flush());
        let stdout = said(&mut sinks.stdout, output.stdout());
        let stderr = said(&mut sinks.stderr, output.stderr());
        ProcessOutput::new(
            output.status(),
            Vec::new(),
            Vec::new(),
            stdout.is_err() || output.stdout_truncated(),
            stderr.is_err() || output.stderr_truncated(),
        )
    }

    /// The caller's stop, or `real` gone by.
    struct Early<'a> {
        stop: &'a dyn ProcessCancellation,
        real: Duration,
    }

    impl ProcessCancellation for Early<'_> {
        fn is_cancelled(&self) -> bool {
            self.stop.is_cancelled()
        }

        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async {
                tokio::select! {
                    () = self.stop.cancelled() => {}
                    () = tokio::time::sleep(self.real) => {}
                }
            })
        }
    }

    impl ExternalProcessRunner for Given {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            // A real sign-in question holds its input open until its answer,
            // for a server that stops at the end of its input. No fake needs
            // that.
            let request = request.with_stdin_hold(None);
            let Some(watchdog) = self
                .watchdog
                .as_ref()
                .filter(|given| given.limit == request.timeout())
            else {
                return self.runner().run(request, cancellation);
            };
            Box::pin(async move {
                let early = Early {
                    stop: cancellation,
                    real: watchdog.real,
                };
                match self.runner().run(request, &early).await {
                    Err(error)
                        if error.kind() == ProcessErrorKind::Cancelled
                            && !cancellation.is_cancelled() =>
                    {
                        watchdog.ran_out.fetch_add(1, Ordering::Relaxed);
                        Err(ProcessError::new(
                            ProcessErrorKind::TimedOut,
                            "external process timed out",
                            error.output().cloned(),
                        ))
                    }
                    ended => ended,
                }
            })
        }
    }
}
