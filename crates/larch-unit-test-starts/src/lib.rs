//! Fails a test executable when a test in it starts a program that isn't on
//! `starts.tsv` (#10149). `docs/rust-testing.md` tells how to use it and what it
//! can't see. An executable that names this crate has the guard, which is C
//! (`guard.c`), since it stands in for functions of libc.

mod list;

use std::{cell::Cell, marker::PhantomData, sync::LazyLock, thread};

/// Which tests may start what, and why.
pub const STARTS: &str = include_str!("../starts.tsv");
const PROBES: &str = include_str!("../probes.tsv");

/// Which tests may open or change more files than the budget, how many, and why.
pub const FILES: &str = include_str!("../files.tsv");

/// The rows of `files.tsv`: a test, its most opens and its most changes.
///
/// # Panics
/// Never: `build.rs` refuses a wrong list.
#[must_use]
pub fn file_rows() -> Vec<(&'static str, u32, u32)> {
    list::file_rows(FILES).expect("build.rs read it")
}

thread_local! {
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
}

pub use list::Row;

/// The rows of `starts.tsv`.
///
/// # Panics
/// Never: `build.rs` refuses a wrong list.
#[must_use]
pub fn rows() -> Vec<Row<'static>> {
    list::rows(STARTS).expect("build.rs read it")
}

/// The allowance of a test to start programs, until it is dropped.
#[derive(Debug)]
#[must_use = "the allowance ends when this is dropped"]
pub struct Starts {
    group: usize,
    /// It is of its thread, which must end it too.
    _thread: PhantomData<*const ()>,
}

/// Allow the test that runs on this thread, and the threads that it makes from now
/// on, what `starts.tsv` lists for it.
///
/// # Panics
/// When the test isn't on the list, or has its allowance already.
pub fn starting_programs() -> Starts {
    starting_programs_when("-")
}

/// As [`starting_programs`], for a test that starts programs only in `mode`.
///
/// # Panics
/// When the test isn't on the list with this mode, or has an allowance already.
pub fn starting_programs_when(mode: &str) -> Starts {
    if_listed(mode).unwrap_or_else(|| {
        let test = thread::current();
        let test = test.name().unwrap_or("a thread without a name");
        panic!("crates/larch-unit-test-starts/starts.tsv doesn't list {test}, mode {mode}")
    })
}

/// As [`starting_programs`], for a test that runs itself again in a child process,
/// whose environment has `variable`. There the mode is `child`, and `None` when the
/// list has no program for it.
///
/// # Panics
/// When the test isn't on the list, or has an allowance already.
#[must_use]
pub fn starting_programs_here_or_in_child(variable: &str) -> Option<Starts> {
    if std::env::var_os(variable).is_some() {
        return if_listed("child");
    }
    Some(starting_programs())
}

/// As [`starting_programs_when`], and `None` in a test that isn't on the list.
fn if_listed(mode: &str) -> Option<Starts> {
    static GROUPS: LazyLock<Vec<(&str, &str)>> = LazyLock::new(|| {
        [STARTS, PROBES]
            .iter()
            .flat_map(|text| list::groups(&list::rows(text).expect("build.rs read it")))
            .collect()
    });
    let test = thread::current();
    let listed = (test.name()?, mode);
    let group = GROUPS.iter().position(|group| *group == listed)? + 1;
    assert!(
        !ALLOWED.replace(true),
        "{} has an allowance already",
        listed.0
    );
    tell(&format!("starts:{group}"));
    Some(Starts {
        group,
        _thread: PhantomData,
    })
}

impl Drop for Starts {
    fn drop(&mut self) {
        // A test that failed has perhaps not come to all of its starts.
        let end = if thread::panicking() {
            "fails"
        } else {
            "stops"
        };
        tell(&format!("{end}:{}", self.group));
        ALLOWED.set(false);
    }
}

/// Tell `guard.c`, which reads the names of threads: safe Rust can't call it.
fn tell(name: &str) {
    let told = thread::Builder::new().name(name.to_owned()).spawn(|| ());
    told.expect("a thread").join().expect("it does nothing");
}
