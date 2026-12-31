//! What a push by force may replace (#10587).
//!
//! A lease on the remote tip that was just read keeps only what comes later.
//! So the tip has to be this checkout's own: in the history of `HEAD`, or of a
//! commit where the local branch once was. Git's reflog remembers those over a
//! rebase, a break and a resumed run. Where there is no reflog, only the
//! history of `HEAD` counts.

use std::{fs, mem, path::Path};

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
    let commit = |id: &str| repository.resolve_revision(&Revision::new(id.as_bytes()));
    let is_in = |older: &str, newer: &str| {
        older == newer
            || commit(older)
                .and_then(|older| repository.is_ancestor(&older, &commit(newer)?))
                .unwrap_or(false)
    };
    let log = log_of(&repository, &format!("refs/heads/{branch}"));
    let tracking = format!("{remote}/{branch}");
    // Where the branch began here. What was there by then is of an earlier
    // branch of its name, unless this one began as the remote's.
    let began = log
        .last()
        .filter(|entry| entry.is_first)
        .filter(|entry| !entry.what.starts_with("clone:") && !entry.what.contains(&tracking))
        .map(|entry| entry.commit.clone());
    let places: Vec<String> = log.into_iter().map(|entry| entry.commit).collect();
    let place_of = |commit: &str| places.iter().position(|place| place == commit);
    // What was on the remote since the last push of this branch, that push too,
    // and was taken in here, but isn't there any more. Whoever has gone back to
    // the tip here too since then knows of it.
    let mut was_pushed = false;
    let gone = log_of(&repository, &format!("refs/remotes/{tracking}"))
        .into_iter()
        .take_while(|entry| {
            let is_last = entry.what == "update by push" && place_of(&entry.commit).is_some();
            !mem::replace(&mut was_pushed, is_last)
        })
        .map(|entry| entry.commit)
        .filter(|known| tip.is_none_or(|tip| !is_in(known, tip)))
        .filter(|known| !began.as_ref().is_some_and(|began| is_in(known, began)))
        .find(|known| {
            let last = places.iter().position(|place| is_in(known, place));
            last.is_some_and(|last| {
                tip.is_none_or(|tip| {
                    place_of(tip).map_or_else(|| is_in(tip, known), |place| place > last)
                })
            })
        });
    let Some(tip) = tip else {
        return gone.map_or(Ok(()), |gone| {
            Err(format!(
                "nothing was pushed: others deleted {branch} on {remote}, which was at {}. If it is to be there again, push it with your own Git, then go on",
                short(&gone)
            ))
        });
    };
    if let Some(gone) = gone {
        let head = commit("HEAD").map_or_else(|_| "HEAD".to_owned(), |head| head.to_hex());
        return Err(format!(
            "nothing was pushed: others put {branch} on {remote} back from {} to {}. To go on from there: `git fetch {remote} {branch}`, `git reset --hard FETCH_HEAD`, then `git cherry-pick` what was committed here since, up to {}. Or push with your own Git what is to be there again",
            short(&gone),
            short(tip),
            short(&head)
        ));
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

/// A line of a reflog: where the reference went and why.
struct Entry {
    commit: String,
    what: String,
    /// Whether the reference was made then.
    is_first: bool,
}

/// The reflog of `reference`, the last line first.
fn log_of(repository: &GixRepository, reference: &str) -> Vec<Entry> {
    let log = repository_path(&repository.location().common_dir)
        .join("logs")
        .join(reference);
    let log = fs::read(log).unwrap_or_default();
    String::from_utf8_lossy(&log)
        .lines()
        .rev()
        .filter_map(|line| {
            let (ids, what) = line.split_once('\t').unwrap_or((line, ""));
            let mut ids = ids.split(' ');
            let before = ids.next()?;
            Some(Entry {
                commit: ids.next()?.to_owned(),
                what: what.to_owned(),
                is_first: before.bytes().all(|digit| digit == b'0'),
            })
        })
        .collect()
}
