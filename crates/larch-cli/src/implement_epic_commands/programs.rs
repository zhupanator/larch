//! What runs the programs that larch starts: the shared process runner, or in a
//! test what its thread was given (#10060, #10149).
use larch_adapters::{NoopProcessObserver, TokioProcessRunner};
use std::sync::Arc;

#[cfg(not(test))]
pub type Programs = TokioProcessRunner;

/// The runner of the programs a command starts. A command that starts one on
/// another thread makes that one a [`worker`].
#[cfg(not(test))]
pub fn programs() -> Programs {
    TokioProcessRunner::new(Arc::new(NoopProcessObserver))
}

#[cfg(test)]
pub use given::{Programs, programs, set_test_programs, set_test_watchdog, worker};

/// `run` for a thread that starts programs: in a test it has the runner of the
/// thread that calls this.
#[cfg(not(test))]
pub const fn worker<T>(run: impl FnOnce() -> T + Send) -> impl FnOnce() -> T + Send {
    run
}

/// What a joined [`worker`] gave. In a test its panic goes on, since a program
/// without an answer panics there.
#[cfg(not(test))]
pub const fn joined<T>(result: std::thread::Result<T>) -> std::thread::Result<T> {
    result
}

/// See the other one.
#[cfg(test)]
pub fn joined<T>(result: std::thread::Result<T>) -> std::thread::Result<T> {
    match result {
        Err(panic) => std::panic::resume_unwind(panic),
        given => given,
    }
}

#[cfg(test)]
mod given {
    use super::{Arc, NoopProcessObserver, TokioProcessRunner};
    use larch_adapters::{
        ConfinedPath, ProcessFileRouting, ProcessOutputRouting, ProcessStdinRouting,
        open_confined_read,
    };
    use larch_core::{
        ExternalProcessRunner, ProcessCancellation, ProcessError, ProcessErrorKind, ProcessFuture,
        ProcessOutput, ProcessRequest,
    };
    use std::io::Read as _;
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

    /// The commands of this thread start their programs through `runner`.
    pub fn set_test_programs(runner: Arc<dyn ExternalProcessRunner>) {
        GIVEN.set(Some(runner));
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
        Given {
            runner: GIVEN.with_borrow(Clone::clone),
            shared: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            watchdog: WATCHDOG.with_borrow(Clone::clone),
        }
    }

    pub fn worker<T>(run: impl FnOnce() -> T + Send) -> impl FnOnce() -> T + Send {
        let runner = GIVEN.with_borrow(Clone::clone);
        let watchdog = WATCHDOG.with_borrow(Clone::clone);
        move || {
            GIVEN.set(runner);
            WATCHDOG.set(watchdog);
            run()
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
            // A real sign-in question holds its input open for seconds after
            // it, for a server that answers before it reads the end. No fake
            // needs that.
            let request = request.with_stdin_open_for(Duration::ZERO);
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
