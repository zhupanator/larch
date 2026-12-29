//! The list of the unit tests that may start programs, against this executable, and the
//! guard against larch's own process runner (`docs/rust-testing.md`, "Programs in unit
//! tests").

#[cfg(test)]
mod tests {
    use crate::programs::programs;
    use larch_adapters::runtime::{Cancellation, LarchRuntime};
    use larch_core::{
        ExternalProcessRunner as _, ExternalProgram, HostUtilityProgram, ProcessRequest,
    };
    use std::{collections::BTreeSet, env, num::NonZeroUsize, process::Command, time::Duration};

    /// Set for the child process of [`a_start_by_larchs_own_runner_fails_the_run`].
    const CHILD: &str = "LARCH_TEST_UNLISTED_START";

    fn itself(arguments: &[&str]) -> Command {
        let mut command = Command::new(env::current_exe().expect("test executable")); // lint-subprocess-via-runner: ok asks this executable for its tests, or for one with a start that fails it
        command.args(arguments);
        command
    }

    #[test]
    fn each_listed_test_is_one_of_this_executable() {
        let _starts = larch_unit_test_starts::starting_programs();
        let listed = itself(&["--list", "--format", "terse"]).output();
        let listed = String::from_utf8(listed.expect("the tests").stdout).expect("text");
        let tests: BTreeSet<&str> = listed
            .lines()
            .filter_map(|line| line.strip_suffix(": test"))
            .collect();
        assert!(tests.len() > 4_000, "{}", tests.len());
        let gone: Vec<_> = larch_unit_test_starts::rows()
            .iter()
            .map(|row| row.test)
            .filter(|test| !tests.contains(test))
            .collect();
        assert_eq!(gone, [""; 0], "starts.tsv lists what isn't a test");
    }

    /// In the child, the start succeeds, the test passes and its run fails.
    #[test]
    fn a_start_by_larchs_own_runner_fails_the_run() {
        if env::var_os(CHILD).is_some() {
            let request = ProcessRequest::new(
                ExternalProgram::HostUtility(HostUtilityProgram::Ps),
                ["-p", "1"],
                env::temp_dir(),
                Duration::from_secs(30),
                Duration::from_secs(1),
                NonZeroUsize::new(4_096).expect("a limit"),
            );
            let run = LarchRuntime::new()
                .expect("runtime")
                .block_on(programs().run(request.expect("a request"), &Cancellation::new()));
            assert!(run.expect("ps").status().success());
            return;
        }
        let _starts = larch_unit_test_starts::starting_programs();
        let name = std::thread::current().name().expect("name").to_owned();
        let output = itself(&["--exact", &name]).env(CHILD, "1").output();
        let output = output.expect("the test");
        let both = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&both);
        assert!(said.contains(" 1 passed"), "{said}");
        assert!(
            said.contains(" started ps, which isn't on its list"),
            "{said}"
        );
        assert_eq!(output.status.code(), Some(101), "{said}");
    }
}
