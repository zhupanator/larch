//! The marks of `test-sets.tsv` against the tests of the running executable.

use std::{collections::BTreeSet, env, process::Command};

const SETS: &str = include_str!("../../larch-validate/test-sets.tsv");

/// The tests that this executable lists with these arguments.
///
/// # Panics
/// When it doesn't list them.
#[must_use]
pub fn listed_tests(arguments: &[&str]) -> BTreeSet<String> {
    let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok asks this executable for its tests
    command.args(["--list", "--format", "terse"]);
    let output = command.args(arguments).output().expect("the tests");
    assert!(output.status.success(), "{output:?}");
    let listed = String::from_utf8(output.stdout).expect("text");
    let tests = listed
        .lines()
        .filter_map(|line| line.strip_suffix(": test"));
    tests.map(str::to_owned).collect()
}

/// The marks of `program` that aren't right, where `tests` are its tests.
///
/// They are of no test, which on the Mac fails every validation, or of one that is
/// ignored: it would run nowhere, and no count shows it. A test that Linux doesn't
/// have can't be left to GitHub, but can have a line that says why it stays on the
/// Mac. This starts the executable once.
///
/// # Panics
/// When this executable has another name than `program`, as after a rename.
#[must_use]
pub fn wrong_marks(program: &str, tests: &BTreeSet<String>) -> Vec<String> {
    let executable = env::current_exe().expect("test executable");
    let name = executable.file_stem().and_then(|name| name.to_str());
    let target = name.and_then(|name| Some(name.rsplit_once('-')?.0));
    assert_eq!(target, program.split('/').nth(1), "renamed: {program}");
    let ignored = listed_tests(&["--ignored"]);
    SETS.lines()
        .filter_map(|line| {
            let line = line.strip_prefix(program)?.strip_prefix('\t')?;
            let (test, rest) = line.split_once('\t')?;
            let may_be_missing = !cfg!(target_os = "macos") && rest.starts_with("mac\t");
            let is_wrong = ignored.contains(test) || !tests.contains(test) && !may_be_missing;
            is_wrong.then(|| test.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{listed_tests, wrong_marks};

    #[test]
    fn each_marked_test_is_one_of_this_executable() {
        let wrong = wrong_marks("larch-test-support/larch_test_support", &listed_tests(&[]));
        assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
    }
}
