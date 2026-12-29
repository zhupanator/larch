//! The guard of the unit tests' starts (`larch-unit-test-starts`) is native code that
//! stands in for functions of libc. It is in the unit test executable alone: neither
//! `larch` nor this test executable has it.

use std::{
    fs::File,
    io::{BufRead as _, BufReader},
    path::Path,
};

/// What follows the apostrophe of "can't" in a message of the guard. It is backwards,
/// so that this executable doesn't hold it for another reason.
const WORDS: &[u8] = b"smargorp fo strats eht hctaw t";

fn holds(file: &Path) -> bool {
    let words: Vec<u8> = WORDS.iter().rev().copied().collect();
    BufReader::with_capacity(1 << 20, File::open(file).expect("a file"))
        .split(b'\'')
        .any(|part| part.expect("a part").starts_with(&words))
}

#[test]
fn neither_larch_nor_an_integration_test_has_the_guard() {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-unit-test-starts/src");
    assert!(
        holds(&sources.join("guard.c")),
        "the guard says it otherwise"
    );
    assert!(!holds(Path::new(env!("CARGO_BIN_EXE_larch"))));
    assert!(!holds(&std::env::current_exe().expect("this executable")));
}
