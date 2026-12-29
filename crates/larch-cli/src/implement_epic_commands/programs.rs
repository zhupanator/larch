//! What runs the programs that `implement-epic` starts: the shared process
//! runner, or in a test what its thread was given (#10060).
use larch_adapters::{NoopProcessObserver, TokioProcessRunner};
use std::sync::Arc;

#[cfg(not(test))]
pub type Programs = TokioProcessRunner;

/// The runner of the programs a verb starts.
#[cfg(not(test))]
pub fn programs() -> Programs {
    TokioProcessRunner::new(Arc::new(NoopProcessObserver))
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

/// `work` for another thread, which starts its programs as this one does:
/// outside a test every thread has the shared runner.
#[cfg(not(test))]
pub fn handed_on<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    work
}

#[cfg(test)]
pub use given::{Programs, handed_on, programs, set_test_programs, set_test_watchdog};

#[cfg(test)]
mod given {
    use super::{
        super::bindings::{set_test_env, test_env},
        Arc, NoopProcessObserver, TokioProcessRunner,
    };
    use larch_core::{
        ExternalProcessRunner, ProcessCancellation, ProcessError, ProcessErrorKind, ProcessFuture,
        ProcessRequest,
    };
    use std::{
        cell::RefCell,
        future::Future,
        pin::Pin,
        sync::atomic::{AtomicU32, Ordering},
        time::Duration,
    };

    pub type Programs = Given;

    /// A test's runner, or the shared one.
    pub struct Given(Arc<dyn ExternalProcessRunner>, Option<Watchdog>);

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

    /// `work` for another thread, which starts its programs and reads its
    /// environment as this one does.
    pub fn handed_on<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
        let runner = GIVEN.with_borrow(Clone::clone);
        let watchdog = WATCHDOG.with_borrow(Clone::clone);
        let environment = test_env();
        move || {
            GIVEN.set(runner);
            WATCHDOG.set(watchdog);
            set_test_env(environment);
            work()
        }
    }

    /// This thread's verbs start their programs through `runner`.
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
        Given(
            GIVEN.with_borrow(Clone::clone).unwrap_or_else(|| {
                Arc::new(TokioProcessRunner::new(Arc::new(NoopProcessObserver)))
            }),
            WATCHDOG.with_borrow(Clone::clone),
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
            // A real sign-in question holds its input open for seconds after
            // it, for a server that answers before it reads the end. No fake
            // needs that.
            let request = request.with_stdin_open_for(Duration::ZERO);
            let Some(watchdog) = self
                .1
                .as_ref()
                .filter(|given| given.limit == request.timeout())
            else {
                return self.0.run(request, cancellation);
            };
            Box::pin(async move {
                let early = Early {
                    stop: cancellation,
                    real: watchdog.real,
                };
                match self.0.run(request, &early).await {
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
