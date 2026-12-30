//! Shared Rust source selection for ownership rules.

use std::collections::BTreeSet;
use std::sync::Arc;

use cargo_metadata::{Metadata, MetadataCommand};

use crate::{LintError, PathSelector, RepoPath, Repository};

/// Return whether a repository-relative path is a Rust test source.
#[must_use]
pub(super) fn is_test_path(path: &str) -> bool {
    path.split('/').any(|part| part == "tests")
        || path.rsplit('/').next().is_some_and(|name| {
            name.starts_with("test_") || name.ends_with("_test.rs") || name == "tests.rs"
        })
}

/// Select tracked Rust sources, preferring workspace package roots when present.
///
/// # Errors
///
/// Returns an error when path globs are invalid or Cargo metadata cannot be read
/// from a present workspace manifest.
pub(super) fn selected_rust_sources(
    repository: &Repository,
) -> Result<Vec<&RepoPath>, LintError> {
    let selector = PathSelector::new(&["**/*.rs"], &["**/target/**"])?;
    let paths = selector.select(repository);
    let package_prefixes = repository.fact(|| workspace_package_prefixes(repository).map(PackagePrefixes))?;
    let Some(package_prefixes) = &package_prefixes.0 else {
        return Ok(paths);
    };
    Ok(paths
        .into_iter()
        .filter(|path| {
            package_prefixes
                .iter()
                .any(|prefix| path_under_prefix(path.as_str(), prefix))
        })
        .collect())
}

/// Read one tracked Rust source and parse it with the shared syntax helper.
///
/// # Errors
///
/// Returns an error when the file cannot be read or is not valid Rust.
pub(super) fn read_rust_syntax(
    repository: &Repository,
    path: &RepoPath,
) -> Result<(String, crate::syntax::RustSyntax), LintError> {
    let source = repository.read_utf8(path)?;
    let syntax = crate::syntax::RustSyntax::parse(path.as_str(), &source)?;
    Ok((source.to_string(), syntax))
}

/// The directories of the workspace's packages, if there is a workspace.
struct PackagePrefixes(Option<BTreeSet<String>>);

/// What Cargo says about the workspace. Rules run side by side, and Cargo runs
/// once for all of them: on macOS, programs started at the same moment could
/// inherit each other's pipes.
pub(super) fn workspace_metadata(repository: &Repository) -> Result<Arc<Metadata>, LintError> {
    repository.fact(|| {
        let mut command = MetadataCommand::new();
        for name in crate::repository::withheld() {
            command.env_remove(name);
        }
        command
            .manifest_path(repository.root().join("Cargo.toml"))
            .current_dir(repository.root())
            .no_deps()
            .exec() // lint-subprocess-via-runner: ok reads Cargo's own metadata
            .map_err(|error| LintError::new(format!("cannot read Cargo metadata: {error}")))
    })
}

fn workspace_package_prefixes(
    repository: &Repository,
) -> Result<Option<BTreeSet<String>>, LintError> {
    let root = repository.root();
    if !root.join("Cargo.toml").is_file() {
        return Ok(None);
    }
    let metadata = workspace_metadata(repository)?;
    let mut prefixes = BTreeSet::new();
    for package in &metadata.packages {
        let package_root = package
            .manifest_path
            .parent()
            .ok_or_else(|| {
                LintError::new(format!(
                    "package {} manifest has no parent directory",
                    package.name
                ))
            })?;
        let relative = package_root.strip_prefix(root).map_err(|_| {
            LintError::new(format!(
                "package {} is outside the repository root",
                package.name
            ))
        })?;
        let prefix = relative
            .components()
            .map(|component| component.as_str())
            .collect::<Vec<_>>()
            .join("/");
        if prefix.is_empty() {
            prefixes.insert(String::new());
        } else {
            prefixes.insert(prefix);
        }
    }
    Ok(Some(prefixes))
}

fn path_under_prefix(path: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return true;
    }
    path == prefix || path.starts_with(&format!("{prefix}/"))
}
