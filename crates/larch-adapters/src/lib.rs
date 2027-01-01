//! Concrete adapters for filesystem, process, Git, time, and service boundaries.

pub mod account_files;
pub mod account_health;
pub mod account_leftovers;
pub mod account_login;
pub mod account_setup;
pub mod accounts;
mod approval_lift;
pub mod clock;
pub mod codex_home;
pub mod cursor_config;
pub mod forge;
pub mod git;
pub mod github;
mod github_actions;
mod github_rest;
pub mod gitlab;
#[cfg(feature = "object-storage")]
pub mod google_auth;
#[cfg(feature = "object-storage")]
pub mod google_storage;
pub mod logging;
pub mod process;
mod process_identity;
pub mod release_assets;
pub mod retry;
pub mod run_lifecycle;
pub mod runtime;
#[cfg(feature = "object-storage")]
pub mod s3_storage;
pub mod upgrade_larch;
pub mod vendor_auth;
pub mod vendor_diagnostics;
pub mod vendor_lifecycle;
pub mod vendor_reviewers;

use larch_core::BuildMetadata;

pub mod bgjob_recovery;
pub mod bgjob_registry;
mod file_io;
mod filesystem;
pub mod http_client;
pub mod phase_detail;
pub mod progress_state;
pub mod run_log_manifest;
mod session_env;
pub mod session_jobs;
mod session_lifecycle;
pub mod stall_recovery;
pub mod statusline;

pub use approval_lift::{lift_holder, lift_holder_by, process_start};
pub use codex_home::{CodexHomeContext, CodexHomeError, CodexHomePreparer};
pub use cursor_config::CursorConfigContext;
pub use file_io::{
    FileIoError, FileIoErrorKind, atomic_write_bytes, atomic_write_bytes_in, atomic_write_in_with,
    atomic_write_utf8, atomic_write_utf8_in, guarded_update_env, open_confined_read,
    read_first_raw_key, read_kv_raw, read_optional_utf8_lossy, read_session_kv_text, read_utf8,
    read_utf8_lossy, remove_optional_file, rename_same_directory,
};
#[cfg(unix)]
pub use filesystem::same_file_stat_metadata;
pub use filesystem::{
    ConfinedPath, PathIntent, PathSafetyError, PathSafetyErrorKind, PluginRoot, RepositoryRoot,
    SecureTempDir, SecureTempFile, TemporaryRoot, ensure_directory_chain,
    is_allowed_session_tmpdir, normalize_path, path_strictly_under, path_under,
    resolve_allow_missing, safe_output_parent, writer_target_allowed,
};
pub(crate) use filesystem::{PrivateFileLock, lock_private_file};
pub use git::{
    AddRequest, ApplyRequest, BranchMutationRequest, CheckoutRequest, CleanRequest, CloneRequest,
    CommitFiles, CommitMessage, CommitRequest, ConfigMutationRequest, EntryKind, ExactDiffRequest,
    FetchMode, FetchRequest, ForceWithLease, GitCli, GitCliError, GitCliInputError,
    GitCliInputErrorKind, GitCliPolicy, GitCliResult, GitConfigKey, GitFilePath, GitLsRemoteTarget,
    GitPath, GitPushTarget, GitRef, GitRefspec, GitRemote, GitToken, GitUrl, GixRepository,
    InitRequest, InterpretTrailersRequest, LsRemoteRequest, MergeFileRequest, MergeRequest,
    MergeTreeRequest, PullRequest, PushRequest, RangeDiffRequest, RebaseRequest,
    RemoteMutationRequest, ResetMode, ResetRequest, RestoreRequest, RmRequest,
    SparseCheckoutRequest, StashRequest, SubmoduleCheckout, SubmoduleRequest, TagMutationRequest,
    VersionRequest, WordDiffRequest, WorktreePath, WorktreeRequest, classify_process_error,
    is_full_ref_name, unified_blob_diff,
};
pub use process::{
    NoopProcessObserver, OpenFileHolderStatus, ProcessFileRouting, ProcessOutputRouting,
    ProcessSinks, ProcessStdinRouting, ReleaseCargoEnd, TokioProcessRunner, probe_open_file_holder,
    probe_open_file_holder_in_kernel, probe_process_command_name, probe_working_directories,
    run_release_cargo,
};
pub use process_identity::{SystemProcessIdentityHost, process_utility_request};
pub use session_env::{
    absolute_lexical, assert_no_symlink_ancestors, assert_no_symlink_path_or_ancestors,
    create_directories, is_directory, is_regular_file, parent_directory, publish_symlink,
    recover_prior_bool, recover_prior_design_value, refuses_symlink, remove_file_if_present,
    resolve_trusted_design_env_source, write_confined_file,
};
pub use session_lifecycle::{
    CLEANUP_AUDIT_LOG_NAME, ImplementTmpdirQuery, SESSION_ACTIVITY_LOCK_NAME, SessionActivityLock,
    SessionIdOutcome, SessionSetupOwner, SessionSetupOwnerObserver, SessionSetupOwnerProbe,
    SessionSetupState, UNCOMMITTED_SESSION_SETUP_MARKER, append_cleanup_audit,
    commit_uncommitted_session_setup, lock_session_activity, parent_process_id,
    remove_session_tmpdir, remove_session_tmpdir_if, remove_session_tmpdir_in,
    resolve_implement_tmpdir, session_setup_state, validate_design_tmpdir, write_session_id,
    write_uncommitted_session_setup_marker,
};
pub use vendor_reviewers::{
    CheckReviewersContext, PanelProbeContext, check_reviewers, prepare_codex_home, probe_panel,
    probe_setups, run_cursor_model_list,
};

/// Return metadata compiled into the adapter layer.
#[must_use]
pub const fn build_metadata() -> BuildMetadata {
    BuildMetadata::new(env!("CARGO_PKG_VERSION"), env!("LARCH_BUILD_TARGET"))
}

#[cfg(test)]
mod tests {
    use super::build_metadata;
    use larch_test_support::{listed_tests, wrong_marks};

    #[test]
    fn each_marked_test_is_one_of_this_executable() {
        let wrong = wrong_marks("larch-adapters/larch_adapters", &listed_tests(&[]));
        assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
    }

    #[test]
    fn build_metadata_uses_the_workspace_version() {
        assert_eq!(build_metadata().version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(build_metadata().target(), env!("LARCH_BUILD_TARGET"));
    }
}
