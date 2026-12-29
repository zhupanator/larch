//! Fails a test executable when a test in it starts a program that isn't on
//! `starts.tsv` (#10149). `docs/rust-testing.md` tells how to use it and what it
//! can't see. An executable that names this crate has the guard, which is C
//! (`guard.c`), since it stands in for functions of libc.

mod list;

use std::{panic::resume_unwind, sync::LazyLock, thread};

/// Which tests may start what, and why.
pub const STARTS: &str = include_str!("../starts.tsv");
const PROBES: &str = include_str!("../probes.tsv");
/// The name of a thread with an allowance, before the number of its group.
const NAME: &str = "starts:";

pub use list::Row;

/// The rows of `starts.tsv`.
///
/// # Panics
/// Never: `build.rs` refuses a wrong list.
#[must_use]
pub fn rows() -> Vec<Row<'static>> {
    list::rows(STARTS).expect("build.rs read it")
}

/// Run `work`, a part of a test that is on the list, with its allowance to start
/// programs. It runs on a thread of its own, so what the test set for its thread
/// before isn't there.
///
/// # Panics
/// When the test isn't on the list, and as `work` does.
pub fn starting_programs<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    starting_programs_when("-", work)
}

/// As [`starting_programs`], for a test that starts programs only in `mode`.
///
/// # Panics
/// When the test isn't on the list with this mode, and as `work` does.
pub fn starting_programs_when<T: Send>(mode: &str, work: impl FnOnce() -> T + Send) -> T {
    static GROUPS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
        [STARTS, PROBES]
            .iter()
            .flat_map(|text| list::groups(&list::rows(text).expect("build.rs read it")))
            .collect()
    });
    let test = thread::current();
    let test = test.name().unwrap_or("a thread without a name");
    let group = GROUPS
        .iter()
        .position(|group| *group == (test, mode))
        .unwrap_or_else(|| {
            panic!("crates/larch-unit-test-starts/starts.tsv doesn't list {test}, mode {mode}")
        });
    let ended = thread::scope(|scope| {
        thread::Builder::new()
            .name(format!("{NAME}{}", group + 1))
            .spawn_scoped(scope, work)
            .expect("a thread")
            .join()
    });
    ended.unwrap_or_else(|panic| resume_unwind(panic))
}
