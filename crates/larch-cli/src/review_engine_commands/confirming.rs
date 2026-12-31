//! What a repository demands of a step's heads, and the reviewer's word on it
//! (#9557): the one place that judges both, for the agreement and for the landing.

use super::{
    checks::{list_in, vouched_on},
    child_rounds::{folder, kept},
    driving::{Brought, Ended, Ledger, Out, Work, begun_for, drive, save, text},
    keeping::restored,
};
use crate::{
    checks_run_commands::records::asked_place, run_and_debug_commands::review::held_in_turn,
};
use larch_core::{
    RepositoryRead as _, Revision as GitRevision,
    review_engine::{
        call::{CallId, Duty},
        checks::Demand,
        confirmed::{Confirmed, Demands, OwnersWord},
        conversation::{Launch, Launched, RunsOn},
        left::Cause,
        subject::{Place, Revision},
    },
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

/// The owner's list of what is due before a push.
const DEMANDED: &str = "demanded.json";
/// That of what is due only before the merge. A step may have none.
const DEMANDED_MERGE: &str = "demanded-merge.json";
const CONFIRMED: &str = "confirmed.json";

/// What a confirmation is asked with.
pub struct Asked<'a> {
    /// The directory of the reviewer's conversation.
    pub dir: &'a Path,
    /// The first attempt of the first part.
    pub call: &'a CallId,
    /// As in [`Work::runs_on`].
    pub runs_on: Result<&'a RunsOn, &'a Out>,
    /// The launch to count as lost, as in [`Work::lost`].
    pub lost: Option<&'a Launched>,
    pub demands: &'a Demands,
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    /// As in [`Work::holds`].
    pub holds: &'a dyn Fn(&str) -> Result<bool, String>,
}

/// What a step's demands are read from.
#[derive(Clone, Copy)]
pub struct Stands<'a> {
    pub step_dir: &'a Path,
    /// The step's clones, those of its earlier sessions too.
    pub clones: &'a [PathBuf],
    /// Its PRs' heads.
    pub revisions: &'a [Revision],
    /// What was repaired after the last round, and where the PRs stood before.
    pub repaired: &'a [(Cause, Vec<Revision>)],
}

/// The demanded checks of a step.
///
/// # Errors
/// A check that is missing, was killed or is unavailable, and a list or a record
/// that isn't there or can't be read. Each blocks, and goes to the step's owner.
pub fn demands(of: &Stands<'_>) -> Result<Demands, String> {
    let mut lists = Vec::new();
    for name in [DEMANDED, DEMANDED_MERGE] {
        lists.push((name.to_owned(), text(&of.step_dir.join(name))?));
    }
    if lists[0].1.is_none() {
        return Err(format!(
            "{DEMANDED} isn't in the step's directory: nothing says which checks the repository demands"
        ));
    }
    let mut words = Vec::new();
    for at in of.revisions {
        for (name, _) in lists.iter().filter(|(_, text)| text.is_some()) {
            words.extend(stands_at(of, name, at)?);
        }
    }
    let checks = listed(of.step_dir)?;
    let mut repaired = Vec::new();
    for (cause, before) in of.repaired {
        if (checks.iter()).any(|it| Cause::job(&it.words.join(" ")) == *cause) {
            let heads: Vec<String> = before.iter().map(|it| it.head.to_string()).collect();
            repaired.push(format!("{cause}, at {}", heads.join(" or ")));
        }
    }
    Ok(Demands {
        lists,
        words,
        repaired,
        revisions: of.revisions.to_vec(),
    })
}

/// How the list `name` stands at a PR's head, in a clone of the step that has it. A
/// clone that wasn't fetched for long can choose the files of a check by an old
/// base, so another one is asked too before a check is missing.
fn stands_at(of: &Stands<'_>, name: &str, at: &Revision) -> Result<Vec<OwnersWord>, String> {
    let mut why = format!(
        "no clone of the step has {}, so its demanded checks can't be told",
        at.head
    );
    for clone in of.clones {
        // What is no checkout has no commit either.
        let Ok(place) = asked_place(clone, None, of.step_dir) else {
            continue;
        };
        let head = GitRevision::new(format!("{}^{{commit}}", at.head));
        let Ok(head) = place.repository.resolve_revision(&head) else {
            continue;
        };
        match vouched_on(&place, &head, &of.step_dir.join(name)) {
            Ok(words) => return Ok(words),
            Err(missing) => why = missing,
        }
    }
    Err(why)
}

/// Every check of the owner's lists in `step_dir`, for what counts as a failure of
/// a demanded one.
///
/// # Errors
/// A list that can't be read.
pub fn listed(step_dir: &Path) -> Result<Vec<Demand>, String> {
    let mut checks = Vec::new();
    for name in [DEMANDED, DEMANDED_MERGE] {
        let file = step_dir.join(name);
        if file.exists() {
            checks.extend(list_in(&file)?.checks);
        }
    }
    Ok(checks)
}

/// Have the demands confirmed, as [`drive`] does it. Another list, word or head than
/// one asked about before is a new part of the same duty.
///
/// # Errors
/// As [`drive`], and a call that confirms nothing.
pub fn confirm(
    asked: &Asked<'_>,
    launch: &mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>,
) -> Result<Ended<Confirmed>, String> {
    if asked.call.duty != Duty::Confirm {
        return Err(format!("{} confirms nothing", asked.call));
    }
    let digest = asked.demands.digest()?;
    let mut call = asked.call.clone();
    loop {
        // An answer that came back from a comment has no question beside it, and
        // tells itself what it is about.
        let other = Cell::new(begun_for(asked.dir, &call, digest.as_str())? == Some(false));
        if !other.get() {
            let ended = drive(
                &Work {
                    dir: asked.dir,
                    call: &call,
                    runs_on: asked.runs_on,
                    bound: digest.as_str(),
                    files: &|launch, refused| asked.demands.files(launch, refused),
                    read: &|reply| asked.demands.read_answer(&reply.of.call, &reply.answer),
                    lost: asked.lost,
                    holds: asked.holds,
                    ledger: asked.ledger,
                    restored: &|of| {
                        let found = restored::<Confirmed>(asked.dir, &of.call)?;
                        other.set(found.as_ref().is_some_and(|it| it.demands != digest));
                        Ok(found)
                    },
                },
                launch,
            );
            if !other.get() {
                return ended;
            }
        }
        call.part += 1;
    }
}

/// Keep the newest confirmation of the round it is of.
///
/// # Errors
/// It can't be written.
pub fn keep_confirmed(step_dir: &Path, confirmed: &Confirmed) -> Result<(), String> {
    let dir = folder(step_dir, confirmed.call.place.round);
    let _held = held_in_turn(&dir)?;
    save(&dir, CONFIRMED, confirmed)
}

/// Whether the reviewer confirmed `demands` after the review's last round, `place`.
///
/// # Errors
/// Why it didn't.
pub fn confirmed(step_dir: &Path, place: &Place, demands: &Demands) -> Result<(), String> {
    let dir = folder(step_dir, place.round);
    let found = kept::<Confirmed>(&dir, CONFIRMED, place)?;
    let found = found.ok_or(
        "the reviewer hasn't confirmed the lists of demanded checks and the owner's word for them: that call is due",
    )?;
    found.opens(demands)
}
