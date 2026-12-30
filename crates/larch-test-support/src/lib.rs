//! Shared, deterministic fixtures for Rust tests in the larch workspace.

/// Refuses to build the tests where Cargo doesn't read `.cargo/config.toml`,
/// which names the runner that isolates them and sets this variable.
const _: &str = env!(
    "LARCH_TEST_RUNNER_CONFIGURED",
    "start Cargo inside the larch checkout: elsewhere it doesn't read .cargo/config.toml, and the tests could use your accounts and vendor CLIs (docs/rust-testing.md)"
);

#[cfg(unix)]
mod accounts;
mod audit_panel;
mod cargo_workspace;
mod clock;
mod design;
mod environment;
mod epic_forge;
mod filesystem;
mod git;
mod held_limit;
mod http;
mod in_process_git;
mod index_stat;
mod installed_git;
mod issue;
mod issue_forge;
mod lift_section;
mod linked_program;
mod prepared;
mod process;
mod process_identity;
mod run_folder;
mod run_forge;
mod run_log;
mod snapshot_util;
mod stored_answers;
mod stored_git;
mod test_sets;
mod vendor;

#[cfg(unix)]
pub use accounts::{ClaudeProject, Invented};
pub use audit_panel::{AuditPanelClis, CLAUDE_SESSION, CODEX_THREAD, codex_answers};
pub use cargo_workspace::{stored_cargo_metadata, write_cargo_workspace};
pub use clock::TestClock;
pub use design::{
    DesignEntrySnapshot, DesignFixture, DesignGithubScenario, DesignParityOracle, DesignSession,
    DesignSessionBuilder, DesignSessionSnapshot, DesignSessionState, DesignStdoutField,
    DesignStdoutSnapshot,
};
pub use environment::{TestEnvironment, coverage_profile};
pub use epic_forge::{EpicScenarioWorld, FakeEpicForge, run_epic_forge_scenarios};
pub use filesystem::TestWorkspace;
#[cfg(unix)]
pub use filesystem::{
    install_script, program_text, rename_program, replace_program, write_program,
};
pub use git::{
    BoundedBytes, ExecutionSnapshot, ExitClass, FixtureCapability, FixtureSkip, GitCommandOutput,
    GitFixture, GitFixtureError, GitObjectFormat, GitRepository, GitRepositoryBuilder,
    ProbeSnapshot, SemanticSnapshot, SnapshotEntry, SnapshotEntryKind,
};
pub use held_limit::{run_past_limit, run_to_limit, run_with_time_while, run_without_time};
pub use http::{HttpResponse, HttpResponseBuilder, HttpResponseError};
pub use in_process_git::{
    commit_now, git, git_try, index_info, merge_conflicts,
    recorded::{
        CLONE_FROM_A_BROKEN_LENDER, CLONE_OF_BROKEN_SETTINGS, CLONE_OF_NOTHING, RecordedGit,
        check_recorded_git, git_of_larch, recorded_groups, recorded_merge,
    },
};
pub use installed_git::installed_git;
pub use issue::{
    IssueEdge, IssueFixture, IssueGraph, IssueGraphBuilder, IssueGraphSnapshot, IssueGraphState,
    IssueNodeSnapshot, IssueParityOracle, IssueRecord, IssueServiceExchange, IssueServiceRequest,
    IssueServiceResponse, IssueServiceStub, IssueState, IssueStdoutField, IssueStdoutSnapshot,
    StubRequest,
};
pub use issue_forge::{
    IssueTracker, ServedTracker, TRACKER_USER, TRACKER_USER_ID, TrackedIssue, serve_github,
    serve_gitlab,
};
pub use lift_section::legacy_lift_section;
pub use linked_program::link_program;
pub use prepared::{copy_folder, prepared};
pub use process::{
    AnsweringRunner, AskedCommand, FakeProcessRunner, NeverCancelled, ProcessOutputBuilder,
};
pub use process_identity::{
    FAKE_CHILD_PID, FAKE_DAEMON_PID, FakeProcess, FakeProcessHost, FakeProcesses, FakeSignal,
    OnTerm, fake_registry_entry,
};
pub use run_folder::RunFolder;
pub use run_forge::{
    BodyEdit, CallHook, FakeApprovalBranch, FakeApprovalChange, FakeChange, FakeIssue,
    FakeLiftClock, FakeLiftEnv, FakeLiftProject, FakePipeline, FakeRunForge, FakeStart, FakeState,
    LostWrite, run_account,
};
pub use run_log::{
    DurabilityState, LocalObjectStore, ObjectMetadata, ObjectStoreError, ObjectStoreErrorKind,
    ParityDifference, ReportSnapshot, ReportingParityOracle, RunLogFixture, RunLogSnapshot,
    RunLogTree, RunLogTreeBuilder,
};
pub use stored_answers::{StoredAnswers, packed_objects};
pub use stored_git::{FORMATTER, StoredGit, archive_differences, sorted_config};
pub use test_sets::{listed_tests, wrong_marks};
pub use vendor::{
    VENDOR_FIXTURE_SCRIPT_FILE, VendorBinarySet, VendorChunk, VendorContractFixture,
    VendorFixtureError, VendorProcessHarness, VendorRunOptions, VendorScript, VendorStream,
    vendor_ready_file, vendor_test_binary_main,
};
