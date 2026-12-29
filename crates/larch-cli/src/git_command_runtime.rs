//! Typed Git command runtime shared by bounded CLI operations.

use larch_adapters::{
    ExactDiffRequest, GitCli, GitCliPolicy, GitRef,
    runtime::{Cancellation, LarchRuntime},
};
use std::path::Path;

use crate::programs::{Programs, programs};

/// Runtime-bound typed Git client components for one trusted repository root.
pub struct GitCommandRuntime {
    pub runtime: LarchRuntime,
    pub cancellation: Cancellation,
    pub policy: GitCliPolicy,
    pub runner: Programs,
}

/// Build the canonical exact, name-only diff request shared by CLI readers.
#[must_use]
pub const fn exact_name_only_request(
    base: Option<GitRef>,
    head: Option<GitRef>,
) -> ExactDiffRequest {
    ExactDiffRequest {
        cached: false,
        binary: false,
        no_ext_diff: false,
        numstat_z_rename_50: false,
        unified_context: None,
        name_only: true,
        name_status: false,
        quiet: false,
        exit_code: false,
        base,
        head,
        paths: Vec::new(),
    }
}

/// Return whether `value` uses the bounded character set accepted for remote
/// and ref labels passed through the Git command adapters.
#[must_use]
pub fn is_git_ref_label(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
}

impl GitCommandRuntime {
    /// Build typed Git command components for `repository_root`.
    ///
    /// # Errors
    ///
    /// Returns an error when the Git policy or Tokio runtime cannot be created.
    pub fn for_repository(repository_root: &Path) -> Result<Self, String> {
        let policy =
            GitCliPolicy::new(repository_root.to_path_buf()).map_err(|error| error.to_string())?;
        let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
        Ok(Self {
            runtime,
            cancellation: Cancellation::new(),
            policy,
            runner: programs(),
        })
    }

    /// Return a typed Git CLI client bound to this runtime's repository policy.
    #[must_use]
    pub fn git_cli(&self) -> GitCli<'_, Programs> {
        GitCli::new(&self.runner, self.policy.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::{handed_on, joined, programs, set_test_programs};
    use larch_adapters::{PathIntent, ProcessFileRouting, ProcessStdinRouting, TemporaryRoot};
    use larch_core::{ExternalProgram, ProcessRequest, VendorProgram};
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder};
    use std::sync::Arc;

    #[test]
    fn a_test_answers_git_on_its_thread() {
        let answers = Arc::new(AnsweringRunner::new(|asked| {
            matches!(asked.line()[..], ["git", "diff", "--name-only", "HEAD"])
                .then(|| ProcessOutputBuilder::success().stdout("a.txt\n").build())
        }));
        set_test_programs(answers.clone());
        let root = std::env::temp_dir();
        let git = GitCommandRuntime::for_repository(&root).expect("runtime");
        let head = GitRef::new("HEAD").expect("ref");
        let request = exact_name_only_request(None, Some(head));
        let changed = git
            .runtime
            .block_on(git.git_cli().exact_diff(request, &git.cancellation))
            .expect("the answer");
        assert_eq!(changed.output().stdout(), b"a.txt\n");
        assert_eq!(answers.asked()[0].directory, root);
    }

    #[test]
    fn a_worker_has_the_runner_of_the_thread_that_starts_it() {
        let run = || {
            let root = std::env::temp_dir();
            let git = GitCommandRuntime::for_repository(&root).expect("runtime");
            git.runtime
                .block_on(git.git_cli().version(&git.cancellation))
                .expect("the answer")
        };
        set_test_programs(Arc::new(AnsweringRunner::new(|asked| {
            matches!(asked.line()[..], ["git", "--version"])
                .then(|| ProcessOutputBuilder::success().stdout("answered").build())
        })));
        let answer =
            joined(std::thread::spawn(handed_on(run)).join(), "the run").expect("no panic");
        assert_eq!(answer.output().stdout(), b"answered");

        set_test_programs(Arc::new(AnsweringRunner::new(|_| None)));
        let ended = std::thread::spawn(handed_on(run)).join();
        let passed_on = std::panic::AssertUnwindSafe(|| joined(ended, "the run"));
        assert!(std::panic::catch_unwind(passed_on).is_err());
    }

    #[test]
    fn an_answer_goes_where_the_streams_of_the_program_lead() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::write(folder.path().join("in"), "the prompt").expect("input");
        let root = TemporaryRoot::resolve(Some(folder.path())).expect("root");
        let path = |name: &str, intent| root.confine(root.path().join(name), intent).expect(name);
        let routing = ProcessFileRouting::separate(
            path("out", PathIntent::Write),
            path("err", PathIntent::Write),
        )
        .with_stdin(ProcessStdinRouting::File(path("in", PathIntent::Read)));
        set_test_programs(Arc::new(AnsweringRunner::new(|asked| {
            (asked.line() == ["codex", "exec"] && asked.stdin == b"the prompt").then(|| {
                ProcessOutputBuilder::success()
                    .stdout("said")
                    .stderr("warned")
                    .build()
            })
        })));
        let second = std::time::Duration::from_secs(1);
        let request = ProcessRequest::new(
            ExternalProgram::Vendor(VendorProgram::Codex),
            ["exec"],
            folder.path().to_owned(),
            second,
            second,
            std::num::NonZeroUsize::MIN,
        )
        .expect("request");
        let output = LarchRuntime::new()
            .expect("runtime")
            .block_on(programs().run_with_files(request, &Cancellation::new(), routing))
            .expect("the answer");
        assert!(output.status().success() && output.stdout().is_empty());
        let read = |name: &str| std::fs::read_to_string(folder.path().join(name)).expect(name);
        assert_eq!(
            (read("out"), read("err")),
            ("said".to_owned(), "warned".to_owned())
        );
    }
}
