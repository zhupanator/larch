use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::time::timeout;

/// How long a fake may take to come up, or a call to end, before the test
/// fails. It only ends a test that hangs. On a busy machine a shell took ten
/// seconds to start, so nothing that works comes near it.
const HANGS: Duration = Duration::from_mins(5);
/// How long a call that hangs may take to end what it started.
const CLEANUP: Duration = Duration::from_mins(1);
/// How far a clock moves at once that stands still at times.
const STEP: Duration = Duration::from_millis(10);

/// Run `call`, whose time limit is `limit`, and let the limit pass only once
/// `up` says that the fake process it started is up.
///
/// A real limit starts with the fake and can end before the fake has done
/// anything, so that a test of what the limit kills has nothing to look at.
/// Here the runtime's clock stands still until the fake is up, and then moves
/// past the limit at once. From there on it runs in real time.
///
/// When the fake never comes up, the limit passes all the same, so that the
/// call ends what it started before the test fails. A call that ends before the
/// fake is up gives its output at once.
///
/// # Panics
/// Panics when the fake is not up within five minutes, when the call goes on for
/// five minutes after its limit, or when the runtime cannot be built.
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
    let over = Arc::new(AtomicBool::new(false));
    let is_over = Arc::clone(&over);
    runtime(stands).block_on(async {
        // A paused clock moves by itself while the runtime is idle, except
        // while a blocking task runs.
        let mut watch = tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            loop {
                if up() {
                    return true;
                }
                if is_over.load(Ordering::Acquire) || started.elapsed() >= HANGS {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let mut call = pin!(call);
        tokio::select! {
            biased;
            came_up = &mut watch => {
                if !stands {
                    tokio::time::pause();
                }
                let came_up = came_up.expect("watch");
                let end = if came_up { HANGS } else { CLEANUP };
                tokio::time::advance(limit).await;
                tokio::time::resume();
                let output = timeout(end, call).await;
                assert!(came_up, "the fake never came up");
                output.expect("the call goes on after its limit")
            }
            output = &mut call => {
                over.store(true, Ordering::Release);
                output
            }
        }
    })
}

/// Run `call` while the clock of its runtime stands still.
///
/// No time limit, grace or pause of that clock passes, so a call that ends
/// waited for none of them, however long the machine takes to run its processes.
///
/// It doesn't see a wait that blocks the thread.
///
/// # Panics
/// Panics when the call has not ended after five minutes. Its times pass then,
/// and it gets a minute to end what it started. Panics too when the runtime
/// cannot be built.
pub fn run_without_time<F: Future>(call: F) -> F::Output {
    time_while(HANGS, || false, call)
}

/// Run `call` while the clock of its runtime moves only as long as `passes`
/// says so.
///
/// That is asked before each step of a hundredth of a second. A step that was
/// let through may still come after the answer has changed.
///
/// It is for a call that must wait a moment at one point, and has time limits
/// at others: a limit passes only by the steps that `passes` lets through, so it
/// says nothing of how long the machine takes to run a process elsewhere.
///
/// # Panics
/// As [`run_without_time`].
pub fn run_with_time_while<F: Future>(
    passes: impl FnMut() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    time_while(HANGS, passes, call)
}

fn time_while<F: Future>(
    hangs: Duration,
    mut passes: impl FnMut() -> bool + Send + 'static,
    call: F,
) -> F::Output {
    runtime(true).block_on(async {
        let (ended, ending) = channel::<()>();
        // One step waits at most, so none is made up for later.
        let (step, mut steps) = tokio::sync::mpsc::channel(1);
        // While this runs, the paused clock doesn't move by itself.
        tokio::task::spawn_blocking(move || {
            let started = Instant::now();
            while ending.recv_timeout(STEP) == Err(RecvTimeoutError::Timeout) {
                if started.elapsed() >= hangs {
                    break;
                }
                if let Ok(step) = step.try_reserve()
                    && passes()
                {
                    step.send(());
                }
            }
        });
        let mut call = pin!(call);
        loop {
            tokio::select! {
                biased;
                step = steps.recv() => if step.is_some() {
                    tokio::time::advance(STEP).await;
                } else {
                    tokio::time::advance(Duration::from_hours(1)).await;
                    tokio::time::resume();
                    let _ = timeout(CLEANUP, call).await;
                    panic!("the call waited for a time, or hangs");
                },
                output = &mut call => {
                    drop(ended);
                    return output;
                }
            }
        }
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
    use super::{run_past_limit, run_to_limit, run_with_time_while, run_without_time, time_while};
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
    #[should_panic(expected = "the call waited for a time, or hangs")]
    fn a_call_that_waits_for_a_time_is_found() {
        time_while(Duration::from_millis(20), || false, async {
            sleep(Duration::from_millis(1)).await;
        });
    }

    #[test]
    fn time_passes_only_while_it_may() {
        let may = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&may);
        let work = || async {
            let started = Instant::now();
            let work = || std::thread::sleep(Duration::from_millis(100));
            tokio::task::spawn_blocking(work).await.expect("work");
            started.elapsed()
        };
        let stood = run_with_time_while(move || seen.load(Ordering::Acquire), async {
            let before = work().await;
            may.store(true, Ordering::Release);
            sleep(Duration::from_millis(30)).await;
            may.store(false, Ordering::Release);
            (before, work().await)
        });
        assert_eq!(stood.0, Duration::ZERO);
        // One step may have been let through, and another one begun.
        assert!(stood.1 <= 2 * super::STEP, "{stood:?}");
    }

    #[test]
    fn a_call_that_ends_before_its_fake_is_up_gives_its_output() {
        assert_eq!(
            run_to_limit(Duration::from_secs(1), || false, async { 7 }),
            7
        );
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
