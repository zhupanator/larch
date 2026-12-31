//! The read behind [`larch_core::merge_gate`], for the merge and for the CI wait.

use larch_adapters::github::{GitHubRunForge, OctocrabGitHubService};
use larch_core::{
    GitHubRepositoryRef, HeadChecks, MergeGate, ProcessCancellation, head_checks,
    implement_epic::forge::RunForge as _,
};

/// Judge the CI of pull request `number` at `head`, by what its own target requires.
///
/// # Errors
/// The checks could not be read, or an answer about the requirements was no
/// refusal and could not be understood.
pub async fn read(
    service: &OctocrabGitHubService,
    cancellation: &dyn ProcessCancellation,
    repository: &GitHubRepositoryRef,
    number: u64,
    head: &str,
) -> Result<MergeGate, String> {
    let read = read_all(service, cancellation, repository, number, head).await;
    read.map(|head| head.gate)
}

/// The same, with every check that gave no success.
///
/// # Errors
/// As [`read`].
pub async fn read_all(
    service: &OctocrabGitHubService,
    cancellation: &dyn ProcessCancellation,
    repository: &GitHubRepositoryRef,
    number: u64,
    head: &str,
) -> Result<HeadChecks, String> {
    let change = format!("{}/{}#{number}", repository.owner(), repository.name());
    GitHubRunForge::new(service, cancellation)
        .gating_ci(&change, head)
        .await
        .map(|gate| head_checks(&gate))
        .map_err(|error| error.detail)
}
