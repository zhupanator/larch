//! What a repository demands of a step's heads, and the reviewer's word on it
//! (#9557): the one place that judges both, for the agreement and for the landing.

use super::{
    checks::{list_in, vouched_on},
    child_rounds::{begin, folder, kept},
    driving::{
        Ended, Launcher, Ledger, Out, Work, begun_for, drive, ended_as, keep, save, text, wrote,
    },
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
        confirmed::{ASKED, Confirmed, Demands, LeftToCi, OwnersWord},
        conversation::{ATTEMPTS, Launched, RunsOn},
        posted::tells_private,
        subject::{Place, Revision},
    },
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

/// The owner's list of what is due before a push.
pub const DEMANDED: &str = "demanded.json";
/// That of what is due only before the merge. A step may have none.
pub const DEMANDED_MERGE: &str = "demanded-merge.json";
/// That of what CI runs too, which has to pass for nothing.
const BESIDE_CI: &str = "beside-ci.json";
const CONFIRMED: &str = "confirmed.json";
/// How the files begin that have the demands which a reviewer was asked about.
const ASKED_DEMANDS: &str = "asked-demands-";
/// The newest one of the round that tells of security.
pub const IN_PRIVATE: &str = "confirmed-private.json";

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
    /// Where more of them may be, and why that can't be read.
    pub unread: &'a [String],
    /// Its PRs' heads.
    pub revisions: &'a [Revision],
    /// As in [`Demands::repaired`].
    pub repaired: &'a [String],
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
    let (mut words, mut left) = (Vec::new(), Vec::new());
    for at in of.revisions {
        for (name, _) in lists.iter().filter(|(_, text)| text.is_some()) {
            let stood = stands_at(of, name, at)?;
            words.extend(stood.0);
            left.extend(stood.1);
        }
    }
    Ok(Demands {
        lists,
        words,
        left,
        repaired: of.repaired.to_vec(),
        revisions: of.revisions.to_vec(),
    })
}

/// How the list `name` stands at a PR's head, in a clone of the step that has it. A
/// clone that wasn't fetched for long can choose the files of a check by an old
/// base, so another one is asked too before a check is missing.
fn stands_at(
    of: &Stands<'_>,
    name: &str,
    at: &Revision,
) -> Result<(Vec<OwnersWord>, Vec<LeftToCi>), String> {
    let mut why = format!(
        "no clone of the step has {}, so its demanded checks can't be told",
        at.head
    );
    if !of.unread.is_empty() {
        why = format!(
            "{why}; more may be where larch can't read: {}",
            of.unread.join("; ")
        );
    }
    for clone in of.clones {
        // What is no checkout has no commit either.
        let Ok(place) = asked_place(clone, None, of.step_dir) else {
            continue;
        };
        let head = GitRevision::new(format!("{}^{{commit}}", at.head));
        let Ok(head) = place.repository.resolve_revision(&head) else {
            continue;
        };
        match vouched_on(&place, &head, &of.step_dir.join(name), &at.of) {
            Ok(stood) => return Ok(stood),
            Err(missing) => why = missing,
        }
    }
    Err(why)
}

/// Whether the owner wrote a list in `step_dir`.
///
/// # Errors
/// Nobody can tell.
pub fn has_lists(step_dir: &Path) -> Result<bool, String> {
    for name in [DEMANDED, DEMANDED_MERGE] {
        if text(&step_dir.join(name))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every check of the owner's lists in `step_dir`, for what counts as a failure that a
/// repair can be of: one beside CI too, which its owner repairs at once.
///
/// # Errors
/// A list that can't be read.
pub fn listed(step_dir: &Path) -> Result<Vec<Demand>, String> {
    let mut checks = Vec::new();
    for name in [DEMANDED, DEMANDED_MERGE, BESIDE_CI] {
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
pub fn confirm(asked: &Asked<'_>, launch: &mut Launcher<'_>) -> Result<Ended<Confirmed>, String> {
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
                    most: ATTEMPTS,
                    restored: &|of| {
                        let found = restored::<Confirmed>(asked.dir, &of.call)?;
                        other.set(found.as_ref().is_some_and(|it| it.demands != digest));
                        Ok(found)
                    },
                },
                launch,
            );
            if !other.get() {
                return ended_as(asked.dir, (asked.call, &call), ended?);
            }
        }
        call.part += 1;
    }
}

/// What the call that answered the work of `call`, a search or a check, said of
/// `demands` too, where it was asked for it. That saves a call of its own.
///
/// # Errors
/// A record that can't be read.
pub fn joined(dir: &Path, call: &CallId, demands: &Demands) -> Result<Option<Confirmed>, String> {
    let digest = demands.digest()?;
    let mut call = call.clone();
    let mut found = None;
    while let Some((by, answer, read)) = wrote(dir, &call)? {
        let asked = text(&read.join(ASKED))?;
        found = asked
            .is_some_and(|asked| asked == digest.as_str())
            .then(|| demands.read_joined(&by, &answer))
            .flatten();
        call.part += 1;
    }
    Ok(found)
}

/// Keep the `demands` that a reviewer is asked about in `place`'s round, as the text whose
/// digest the records of that have: where a repository moves, its present name goes into
/// both.
///
/// # Errors
/// It can't be written.
pub fn keep_demands(step_dir: &Path, place: &Place, demands: &Demands) -> Result<(), String> {
    let dir = begin(&folder(step_dir, place.round))?;
    let digest = demands.digest()?;
    let name = format!("{ASKED_DEMANDS}{}.json", &digest.as_str()[..16]);
    if dir.join(&name).exists() {
        return Ok(());
    }
    keep(&dir, &name, demands.text()?.as_bytes())
}

/// Keep the newest confirmation of the round it is of.
///
/// # Errors
/// It can't be written.
pub fn keep_confirmed(step_dir: &Path, confirmed: &Confirmed) -> Result<(), String> {
    let dir = begin(&folder(step_dir, confirmed.call.place.round))?;
    let _held = held_in_turn(&dir)?;
    // A later part takes this one's place, and not what it told.
    if tells_private(confirmed) {
        save(&dir, IN_PRIVATE, confirmed)?;
    }
    save(&dir, CONFIRMED, confirmed)
}

/// Whether a confirmation of the review in `step_dir`, which ended at `last`, tells of
/// security: what came after it can tell of that in other words.
///
/// # Errors
/// One that can't be read.
pub fn told_in_private(step_dir: &Path, last: &Place) -> Result<bool, String> {
    for round in 1..=last.round {
        let place = Place {
            round,
            ..last.clone()
        };
        for name in [CONFIRMED, IN_PRIVATE] {
            let found = kept::<Confirmed>(&folder(step_dir, round), name, &place)?;
            if found.is_some_and(|it| tells_private(&it)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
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
