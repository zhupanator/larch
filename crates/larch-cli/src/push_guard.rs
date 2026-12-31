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

/// Let a push replace `tip`, which `branch` has on `remote`, only if this
/// checkout made it or had it, and nobody put the branch back or deleted it.
///
/// # Errors
/// What others did, and how to take it in.
pub fn own_tip(root: &Path, remote: &str, branch: &str, tip: Option<&str>) -> Result<(), String> {
    let repository = GixRepository::discover(root).map_err(|error| error.to_string())?;
    let places: Vec<String> = log_of(&repository, &format!("refs/heads/{branch}"))
        .into_iter()
        .map(|(place, _)| place)
        .collect();
    let place_of = |commit: &str| places.iter().position(|place| place == commit);
    // An earlier branch of this name isn't in the log of this one.
    let pushed = log_of(&repository, &format!("refs/remotes/{remote}/{branch}"))
        .into_iter()
        .find(|(commit, what)| what == "update by push" && place_of(commit).is_some())
        .map(|(commit, _)| commit);
    let Some(tip) = tip else {
        return pushed.map_or(Ok(()), |pushed| {
            Err(format!(
                "nothing was pushed: others deleted {branch} on {remote}, which was at {}. If it is to be there again, push it with your own Git, then go on",
                short(&pushed)
            ))
        });
    };
    if let Some(pushed) = pushed.filter(|pushed| pushed != tip) {
        let commit = |id: &str| repository.resolve_revision(&Revision::new(id.as_bytes()));
        let is_in = |older: &str, newer: &str| {
            commit(older)
                .and_then(|older| repository.is_ancestor(&older, &commit(newer)?))
                .unwrap_or(false)
        };
        // Whoever has gone back there too since that push knows of it.
        let was_before = place_of(tip).map_or_else(
            || is_in(tip, &pushed),
            |place| Some(place) > place_of(&pushed),
        );
        let is_back = was_before && !is_in(&pushed, tip);
        if is_back {
            return Err(format!(
                "nothing was pushed: others put {branch} on {remote} back from {} to {}. Go on from there after `git fetch {remote} {branch}` and `git reset --hard FETCH_HEAD`, or push with your own Git what is to be there again",
                short(&pushed),
                short(tip)
            ));
        }
    }
    // What was pushed from here was such a place itself.
    if place_of(tip).is_some() {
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
        .map(|commit| short(commit))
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

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

/// Where `reference` was and why, by its reflog, the last one first.
fn log_of(repository: &GixRepository, reference: &str) -> Vec<(String, String)> {
    let log = repository_path(&repository.location().common_dir)
        .join("logs")
        .join(reference);
    let log = fs::read(log).unwrap_or_default();
    String::from_utf8_lossy(&log)
        .lines()
        .rev()
        .filter_map(|line| {
            let (ids, what) = line.split_once('\t').unwrap_or((line, ""));
            Some((ids.split(' ').nth(1)?.to_owned(), what.to_owned()))
        })
        .collect()
}
