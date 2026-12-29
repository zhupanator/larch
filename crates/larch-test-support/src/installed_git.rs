//! The installed `git` for the setups of integration tests.

use std::{path::Path, process::Command};

use crate::in_process_git::DATE;

/// Run the installed `git` in `directory`, and return what it prints without its
/// last line ends, as the in-process [`git`](crate::git) does.
///
/// It is for what [`prepared`](crate::prepared) builds once, and for a step that
/// the in-process `git` doesn't have. Only the settings of the repository count,
/// every commit has the one date of the in-process `git`, and no maintenance starts.
/// The rest of its environment is the test's, which `isolation/run-test.sh` cleared.
///
/// # Panics
/// When `git` fails or prints anything but UTF-8.
#[expect(
    clippy::must_use_candidate,
    reason = "most commands are run for what they change"
)]
#[track_caller]
pub fn installed_git(directory: &Path, arguments: &[&str]) -> String {
    let date = format!("{DATE} +0000");
    let output = Command::new("git") // lint-subprocess-via-runner: ok test-only setups of integration tests
        .args(arguments)
        .current_dir(directory)
        .envs([
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_SYSTEM", "/dev/null"),
            ("GIT_AUTHOR_DATE", date.as_str()),
            ("GIT_COMMITTER_DATE", date.as_str()),
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "gc.auto"),
            ("GIT_CONFIG_VALUE_0", "0"),
            ("GIT_CONFIG_KEY_1", "maintenance.auto"),
            ("GIT_CONFIG_VALUE_1", "false"),
        ])
        .output()
        .expect("start git");
    assert!(
        output.status.success(),
        "git {arguments:?} in {}: {}",
        directory.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git printed UTF-8")
        .trim_end_matches('\n')
        .to_owned()
}
