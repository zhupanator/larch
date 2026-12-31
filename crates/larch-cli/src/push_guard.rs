//! What a push by force may replace (#10587).
//!
//! A lease on the remote tip that was just read keeps only what comes later.
//! So the tip has to be this checkout's own: in the history of `HEAD`, or of a
//! commit where the local branch once was. Git's reflog remembers those over a
//! rebase, a break and a resumed run. Where there is no reflog, only the
//! history of `HEAD` counts.

use std::{fs, path::Path};

use larch_adapters::{FetchMode, FetchRequest, GitRefspec, GitRemote, GixRepository};
use larch_core::{ObjectId, RepositoryRead as _, Revision};

use crate::{git_command_runtime::GitCommandRuntime, hook_commands::repository_path};

/// How many commits a refusal names, and how many it looks for.
const NAMED: usize = 5;
const LOOKED_FOR: usize = 100;

/// Let a push by force replace `tip`, which `branch` has on `remote`, only if
/// this checkout made it or had it.
///
/// # Errors
/// The commits that would be lost, and how to take them in.
pub fn own_tip(root: &Path, remote: &str, branch: &str, tip: &str) -> Result<(), String> {
    let repository = GixRepository::discover(root).map_err(|error| error.to_string())?;
    let places = places_of(&repository, branch);
    // What was pushed from here was such a place itself.
    if places.iter().any(|place| place == tip) {
        return Ok(());
    }
    let others = theirs(root, remote, branch, tip).and_then(|tip| {
        // Opened again, for what was fetched.
        let repository = GixRepository::discover(root).map_err(|error| error.to_string())?;
        let holds_it = |place: &String| {
            repository
                .resolve_revision(&Revision::new(place.as_bytes()))
                .and_then(|place| repository.is_ancestor(&tip, &place))
                .unwrap_or(false)
        };
        if places.iter().any(holds_it) {
            return Ok(Vec::new());
        }
        let head = repository
            .resolve_revision(&Revision::new(b"HEAD"))
            .map_err(|error| error.to_string())?;
        repository
            .walk_commits_range(&head, &tip, LOOKED_FOR)
            .map_err(|error| error.to_string())
    });
    let others = match others {
        Ok(others) if others.is_empty() => return Ok(()),
        Ok(others) => others
            .iter()
            .map(|commit| commit.id.to_hex())
            .take_while(|commit| !places.contains(commit))
            .collect(),
        Err(_) => vec![tip.to_owned()],
    };
    let more = match others.len().saturating_sub(NAMED) {
        0 => "",
        _ => " and older ones",
    };
    let named: Vec<&str> = others
        .iter()
        .take(NAMED)
        .map(|commit| commit.get(..12).unwrap_or(commit))
        .collect();
    Err(format!(
        "nothing was pushed: {branch} on {remote} has commits that this checkout never had: {}{more}. Take them in with `git pull --rebase {remote} {branch}`, then go on",
        named.join(", ")
    ))
}

/// The commit `tip` of `branch` on `remote`, fetched if it isn't here yet.
///
/// # Errors
/// A fetch that failed.
pub fn theirs(root: &Path, remote: &str, branch: &str, tip: &str) -> Result<ObjectId, String> {
    let find = || {
        GixRepository::discover(root)
            .and_then(|repository| repository.resolve_revision(&Revision::new(tip.as_bytes())))
            .map_err(|error| error.to_string())
    };
    find().or_else(|_| {
        let git = GitCommandRuntime::for_repository(root)?;
        let request = FetchRequest {
            remote: GitRemote::new(remote).map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("refs/heads/{branch}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        git.runtime
            .block_on(git.git_cli().fetch(request, &git.cancellation))
            .map_err(|_| format!("{branch} could not be fetched from {remote}"))?;
        find()
    })
}

/// The commits where the local `branch` was, by its reflog, the last one first.
fn places_of(repository: &GixRepository, branch: &str) -> Vec<String> {
    let log = repository_path(&repository.location().common_dir)
        .join("logs/refs/heads")
        .join(branch);
    let log = fs::read(log).unwrap_or_default();
    let mut places: Vec<String> = String::from_utf8_lossy(&log)
        .lines()
        .rev()
        .filter_map(|line| line.split(' ').nth(1).map(ToOwned::to_owned))
        .collect();
    places.dedup();
    places
}
