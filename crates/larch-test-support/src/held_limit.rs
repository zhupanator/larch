use std::{
    future::Future,
    sync::mpsc::{RecvTimeoutError, channel},
    thread,
    time::{Duration, Instant},
};

/// How long a fake may take to come up, or a call to end, before the test
/// fails. It only ends a test that hangs. On a busy machine a shell took ten
/// seconds to start, so nothing that works comes near it.
const HANGS: Duration = Duration::from_mins(5);

/// Run `call`, whose time limit is `limit`, and let the limit pass only once
/// `up` says that the fake process it started is up.
///
/// A real limit starts with the fake and can end before the fake has done
/// anything, so that a test of what the limit kills has nothing to look at.
/// Here the runtime's clock stands still until the fake is up, and then moves
/// past the limit at once. From there on it runs in real time.
///
/// When the fake never comes up, the limit passes all the same, so that the
/// call ends what it started before the test fails.
///
/// # Panics
/// Panics when the fake is not up within five minutes, or when the runtime
/// cannot be built.
pub fn run_to_limit<F: Future>(
    limit: Duration,
    up: impl Fn() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    on_moved_clock(true, limit, up, call)
}

/// [`run_to_limit`], for a call that needs time to pass before the fake is up,
/// since it polls or waits a moment itself.
///
/// The clock runs in real time from the start, and moves past the limit once
/// the fake is up. So `limit` must be one that a busy machine doesn't reach.
///
/// # Panics
/// As [`run_to_limit`], and when `limit` could pass before the fake is up.
pub fn run_past_limit<F: Future>(
    limit: Duration,
    up: impl Fn() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    assert!(limit > HANGS, "{limit:?} may pass by itself");
    on_moved_clock(false, limit, up, call)
}

fn on_moved_clock<F: Future>(
    stands: bool,
    limit: Duration,
    up: impl Fn() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    runtime(stands).block_on(async {
        // A paused clock moves by itself while the runtime is idle, except
        // while a blocking task runs.
        let watch = tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            loop {
                if up() {
                    return true;
                }
                if started.elapsed() >= HANGS {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let pass = async {
            let came_up = watch.await;
            if !stands {
                tokio::time::pause();
            }
            tokio::time::advance(limit).await;
            tokio::time::resume();
            came_up
        };
        let (output, came_up) = tokio::join!(call, pass);
        assert!(came_up.expect("watch"), "the fake never came up");
        output
    })
}

/// Run `call` while the clock of its runtime stands still, so that it ends only
/// by what its processes do. No time limit, grace or pause of its own passes.
///
/// This tells a call that ends with its process from one that waits for a
/// time, however long the machine takes to run the process.
///
/// # Panics
/// Panics when the call waits for a time, once five minutes have shown that
/// nothing else ends it. Its times pass then, so that it ends what it started.
/// Panics too when the runtime cannot be built.
pub fn run_without_time<F: Future>(call: F) -> F::Output {
    without_time(HANGS, call)
}

fn without_time<F: Future>(hangs: Duration, call: F) -> F::Output {
    runtime(true).block_on(async {
        let (ended, ending) = channel::<()>();
        // While this runs, the paused clock doesn't move by itself.
        let watch = tokio::task::spawn_blocking(move || {
            ending.recv_timeout(hangs) == Err(RecvTimeoutError::Disconnected)
        });
        let output = call.await;
        drop(ended);
        assert!(watch.await.expect("watch"), "the call waited for a time");
        output
    })
}

fn runtime(stands: bool) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(stands)
        .build()
        .expect("runtime")
}

#[cfg(test)]
mod tests {
    use super::{run_past_limit, run_without_time, without_time};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };
    use tokio::time::{Instant, sleep, timeout};

    #[test]
    fn a_call_that_waits_for_no_time_ends() {
        let started = run_without_time(async {
            let started = Instant::now();
            tokio::task::spawn_blocking(|| ()).await.expect("work");
            started.elapsed()
        });
        assert_eq!(started, Duration::ZERO);
    }

    #[test]
    #[should_panic(expected = "the call waited for a time")]
    fn a_call_that_waits_for_a_time_is_found() {
        without_time(Duration::from_millis(20), async {
            sleep(Duration::from_millis(1)).await;
        });
    }

    #[test]
    fn a_limit_passes_once_the_fake_is_up() {
        let limit = Duration::from_hours(1);
        let up = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&up);
        let call = async {
            // The clock runs before the fake is up.
            sleep(Duration::from_millis(1)).await;
            up.store(true, Ordering::Release);
            timeout(limit, std::future::pending::<()>()).await
        };
        assert!(run_past_limit(limit, move || seen.load(Ordering::Acquire), call).is_err());
    }
}
