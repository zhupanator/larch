//! The formatter of a reformat step, started as `/implement-epic` starts it. Its
//! whole runs answer for this one (`larch-cli`'s `whole_run/recorded.rs`).

#![cfg(unix)]

use std::{fs, num::NonZeroUsize, time::Duration};

use larch_adapters::{TokioProcessRunner, runtime::LarchRuntime};
use larch_core::{ExternalProcessRunner as _, ExternalProgram, FormatterProgram, ProcessRequest};
use larch_test_support::{FORMATTER, NeverCancelled};

#[test]
fn make_fmt_rewrites_the_folder_that_it_is_given() {
    let clone = tempfile::tempdir().expect("clone");
    fs::write(clone.path().join("Makefile"), FORMATTER).expect("Makefile");
    fs::write(clone.path().join("README.md"), "# A project\n").expect("README.md");
    let request = ProcessRequest::new(
        ExternalProgram::Formatter(FormatterProgram::named("make").expect("make")),
        ["fmt"],
        clone.path().to_path_buf(),
        Duration::from_mins(1),
        Duration::from_secs(2),
        NonZeroUsize::new(64 * 1024).expect("a limit"),
    )
    .expect("request");
    let output = LarchRuntime::new()
        .expect("runtime")
        .block_on(TokioProcessRunner::default().run(request, &NeverCancelled))
        .expect("make");
    assert!(output.status().success(), "{output:?}");
    assert_eq!(output.stdout(), b"printf 'Formatted.\\n' > README.md\n");
    let formatted = fs::read_to_string(clone.path().join("README.md"));
    assert_eq!(formatted.expect("README.md"), "Formatted.\n");
}
