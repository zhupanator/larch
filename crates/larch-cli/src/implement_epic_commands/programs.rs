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

#[cfg(test)]
pub use given::{Programs, programs, set_test_programs};

#[cfg(test)]
mod given {
    use super::{Arc, NoopProcessObserver, TokioProcessRunner};
    use larch_core::{ExternalProcessRunner, ProcessCancellation, ProcessFuture, ProcessRequest};
    use std::cell::RefCell;

    pub type Programs = Given;

    /// A test's runner, or the shared one.
    pub struct Given(Arc<dyn ExternalProcessRunner>);

    thread_local! {
        static GIVEN: RefCell<Option<Arc<dyn ExternalProcessRunner>>> =
            const { RefCell::new(None) };
    }

    /// This thread's verbs start their programs through `runner`.
    pub fn set_test_programs(runner: Arc<dyn ExternalProcessRunner>) {
        GIVEN.set(Some(runner));
    }

    pub fn programs() -> Programs {
        Given(
            GIVEN.with_borrow(Clone::clone).unwrap_or_else(|| {
                Arc::new(TokioProcessRunner::new(Arc::new(NoopProcessObserver)))
            }),
        )
    }

    impl ExternalProcessRunner for Given {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            cancellation: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            self.0.run(request, cancellation)
        }
    }
}
