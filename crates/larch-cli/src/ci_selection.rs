//! The commands of `larch ci`, and the staging of the merge queue's main-cache
//! candidates.

use std::{path::PathBuf, process::ExitCode};

use clap::{Args, Subcommand};
use larch_core::{
    CandidateContract, CandidateRequest, parse_maximum_bytes, parse_source, parse_tool_versions,
    promote_candidate, stage_candidate,
};

#[derive(Subcommand)]
pub enum CiCommand {
    /// Choose the next action from one CI status snapshot.
    #[command(disable_help_flag = true)]
    Decide(crate::ci_monitor_commands::Arguments),
    /// Read one pull request's CI, merge, and behind state.
    #[command(disable_help_flag = true)]
    Status(crate::ci_monitor_commands::Arguments),
    /// Poll pull-request CI until the next workflow action is known.
    #[command(disable_help_flag = true)]
    Wait(crate::ci_monitor_commands::Arguments),
    /// Classify one failed run's jobs into locally fixable repair inputs.
    #[command(name = "failed-jobs", disable_help_flag = true)]
    FailedJobs(crate::ci_failure_commands::Arguments),
    /// Write a bounded, redacted digest of one failed run's logs.
    #[command(name = "distill-log", disable_help_flag = true)]
    DistillLog(crate::ci_failure_commands::Arguments),
    /// Ask GitHub to rerun only the failed jobs of one workflow run.
    #[command(name = "rerun-failed", disable_help_flag = true)]
    RerunFailed(crate::ci_failure_commands::Arguments),
    /// Count how many base-branch commits the checkout is behind.
    #[command(name = "behind-count", disable_help_flag = true)]
    BehindCount(crate::ci_failure_commands::Arguments),
    /// Report the default branch's push CI health.
    #[command(name = "main-health", disable_help_flag = true)]
    MainHealth(crate::ci_failure_commands::Arguments),
    /// Stage a merge-group main-cache candidate artifact.
    #[command(name = "stage-main-cache-candidate")]
    StageMainCacheCandidate(StageMainCacheCandidateArguments),
    /// Verify and promote a merge-group main-cache candidate artifact.
    #[command(name = "verify-main-cache-candidate")]
    VerifyMainCacheCandidate(VerifyMainCacheCandidateArguments),
    /// Copy a coverage executable into a proven Rust integration artifact.
    #[command(name = "prepare-rust-integration-artifact")]
    PrepareRustIntegrationArtifact(
        crate::ci_policy_candidate_commands::PrepareRustIntegrationArtifactArgs,
    ),
    /// Stage and verify a Rust policy cache candidate under fixed provenance.
    #[command(name = "stage-rust-policy-candidate")]
    StageRustPolicyCandidate(crate::ci_policy_candidate_commands::StageRustPolicyCandidateArgs),
    /// Promote a verified merge-group bundle into trusted main provenance.
    #[command(name = "promote-rust-policy-candidate")]
    PromoteRustPolicyCandidate(crate::ci_policy_candidate_commands::PromoteRustPolicyCandidateArgs),
}

#[derive(Args)]
pub struct StageMainCacheCandidateArguments {
    #[arg(long = "artifact-name")]
    artifact_name: String,
    #[arg(long = "cache-class")]
    cache_class: String,
    #[arg(long = "cache-key")]
    cache_key: String,
    #[arg(long = "candidate-dir")]
    candidate_dir: PathBuf,
    #[arg(long = "maximum-bytes")]
    maximum_bytes: String,
    #[arg(long = "producer-event")]
    producer_event: String,
    #[arg(long = "producer-job")]
    producer_job: String,
    #[arg(long = "producer-ref")]
    producer_ref: String,
    #[arg(long = "source-sha")]
    source_sha: String,
    #[arg(long = "source", required = true)]
    sources: Vec<String>,
    #[arg(long = "tool-version")]
    tool_versions: Vec<String>,
}

#[derive(Args)]
pub struct VerifyMainCacheCandidateArguments {
    #[arg(long = "artifact-name")]
    artifact_name: String,
    #[arg(long = "cache-class")]
    cache_class: String,
    #[arg(long = "cache-key")]
    cache_key: String,
    #[arg(long = "candidate-dir")]
    candidate_dir: PathBuf,
    #[arg(long = "maximum-bytes")]
    maximum_bytes: String,
    #[arg(long = "output-dir")]
    output_dir: PathBuf,
    #[arg(long = "producer-job")]
    producer_job: String,
    #[arg(long = "source-sha")]
    source_sha: String,
    #[arg(long = "expected-tool-version", required = true)]
    expected_tool_versions: Vec<String>,
}

pub fn run(command: CiCommand) -> ExitCode {
    match command {
        CiCommand::Decide(arguments) => crate::ci_monitor_commands::decide(&arguments),
        CiCommand::Status(arguments) => crate::ci_monitor_commands::status(&arguments),
        CiCommand::Wait(arguments) => crate::ci_monitor_commands::wait(&arguments),
        CiCommand::FailedJobs(arguments) => crate::ci_failure_commands::failed_jobs(&arguments),
        CiCommand::DistillLog(arguments) => crate::ci_failure_commands::distill_log(&arguments),
        CiCommand::RerunFailed(arguments) => crate::ci_failure_commands::rerun_failed(&arguments),
        CiCommand::BehindCount(arguments) => crate::ci_failure_commands::behind_count(&arguments),
        CiCommand::MainHealth(arguments) => crate::ci_failure_commands::main_health(&arguments),
        CiCommand::StageMainCacheCandidate(arguments) => stage_main_cache_candidate(&arguments),
        CiCommand::VerifyMainCacheCandidate(arguments) => verify_main_cache_candidate(&arguments),
        CiCommand::PrepareRustIntegrationArtifact(arguments) => ExitCode::from(
            crate::ci_policy_candidate_commands::prepare_rust_integration_artifact(&arguments),
        ),
        CiCommand::StageRustPolicyCandidate(arguments) => ExitCode::from(
            crate::ci_policy_candidate_commands::stage_rust_policy_candidate(&arguments),
        ),
        CiCommand::PromoteRustPolicyCandidate(arguments) => ExitCode::from(
            crate::ci_policy_candidate_commands::promote_rust_policy_candidate(&arguments),
        ),
    }
}

fn stage_main_cache_candidate(arguments: &StageMainCacheCandidateArguments) -> ExitCode {
    match stage_main_cache_candidate_inner(arguments) {
        Ok(verified) => {
            println!("CACHE_CLASS={}", verified.cache_class);
            println!("TOTAL_BYTES={}", verified.total_bytes);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Main cache candidate staging failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn verify_main_cache_candidate(arguments: &VerifyMainCacheCandidateArguments) -> ExitCode {
    match verify_main_cache_candidate_inner(arguments) {
        Ok(verified) => {
            println!("CACHE_CLASS={}", verified.cache_class);
            println!("TOTAL_BYTES={}", verified.total_bytes);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Main cache candidate verification failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn stage_main_cache_candidate_inner(
    arguments: &StageMainCacheCandidateArguments,
) -> Result<larch_core::VerifiedCandidate, larch_core::CandidateError> {
    let sources = arguments
        .sources
        .iter()
        .map(|value| parse_source(value))
        .collect::<Result<Vec<_>, _>>()?;
    let request = CandidateRequest {
        artifact_name: arguments.artifact_name.clone(),
        cache_class: arguments.cache_class.clone(),
        cache_key: arguments.cache_key.clone(),
        candidate_dir: arguments.candidate_dir.clone(),
        maximum_bytes: parse_maximum_bytes(&arguments.maximum_bytes)?,
        producer_event: arguments.producer_event.clone(),
        producer_job: arguments.producer_job.clone(),
        producer_ref: arguments.producer_ref.clone(),
        source_sha: arguments.source_sha.clone(),
        sources,
        tool_versions: parse_tool_versions(&arguments.tool_versions)?,
    };
    stage_candidate(&request)
}

fn verify_main_cache_candidate_inner(
    arguments: &VerifyMainCacheCandidateArguments,
) -> Result<larch_core::VerifiedCandidate, larch_core::CandidateError> {
    let contract = CandidateContract {
        artifact_name: arguments.artifact_name.clone(),
        cache_class: arguments.cache_class.clone(),
        cache_key: arguments.cache_key.clone(),
        maximum_bytes: parse_maximum_bytes(&arguments.maximum_bytes)?,
        producer_job: arguments.producer_job.clone(),
        source_sha: arguments.source_sha.clone(),
        expected_tool_versions: parse_tool_versions(&arguments.expected_tool_versions)?,
    };
    promote_candidate(&arguments.candidate_dir, &arguments.output_dir, &contract)
}
