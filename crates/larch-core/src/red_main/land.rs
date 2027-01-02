//! What the owner of the claim does with its repair: keep the claim while it
//! works, hand a ready change over, merge it, or give up.

use super::{
    claim::{Change, Claim, ClaimWrite, Repair},
    enter::{ChangeNow, RepairForge, TRIES, parsed, write},
    filing,
};
use crate::implement_epic::forge::{Failure, FailureKind, RunFuture};

/// How long the owner's last call may be past before a wait renews it.
const RENEW_AFTER_SECONDS: u64 = 10 * 60;

/// A repair's pull request as the merge needs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Look {
    pub now: ChangeNow,
    pub branch: String,
    /// Its branch is in this repository, and it goes to the default branch.
    pub is_ours: bool,
    pub is_draft: bool,
    /// The merge queue has it.
    pub is_queued: bool,
    /// Why it has to change before it can be merged, as after a conflict.
    pub obstacle: Option<Obstacle>,
    pub checks: Checks,
}

/// Each says why in a sentence's words.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Obstacle {
    Conflict(String),
    /// It lacks the newest commits, which matters only once it is merged.
    Behind(String),
}

impl Look {
    /// Whether an agent has to change it before anybody can approve or merge it.
    #[must_use]
    pub const fn needs_work(&self) -> bool {
        matches!(self.obstacle, Some(Obstacle::Conflict(_)))
            || self.is_draft
            || !matches!(self.now, ChangeNow::Open { .. })
            || matches!(self.checks, Checks::Failed(_))
    }
}

/// The checks at a pull request's head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Checks {
    Passed,
    Waiting,
    /// The names of those that failed.
    Failed(Vec<String>),
}

/// GitHub's answer to a merge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Merge {
    Merged {
        commit: String,
    },
    /// The queue has it, or GitHub didn't say. The next look tells.
    Asked,
    /// It surely didn't happen.
    Refused(String),
}

/// Why nothing may merge any more, as after a cancellation. An error says that nobody
/// knows, so nothing merges then either.
pub type Stopped<'a> = &'a (dyn Fn() -> Result<Option<String>, String> + Sync);

/// The answer in place of a merge that `stopped` forbids.
///
/// # Errors
/// When nobody knows whether anything may merge.
pub fn refused(stopped: Stopped<'_>) -> Result<Option<Merge>, Failure> {
    let why = stopped().map_err(|why| Failure::new(FailureKind::Other, why))?;
    Ok(why.map(Merge::Refused))
}

/// What [`land`] asks of the forge beside the claim.
pub trait LandForge: Send + Sync {
    /// The queue and the checks are read only for a merge, which gives the
    /// seconds that it has `waited` for them.
    fn look(&self, number: u64, waited: Option<u64>) -> RunFuture<'_, Look>;
    /// Merge the pull request if `head` is still its head and nothing is owed.
    /// A right to bypass a rule is never used.
    /// `stopped` is asked right before each request that could merge it, or queue it.
    fn merge<'a>(
        &'a self,
        number: u64,
        head: &'a str,
        stopped: Stopped<'a>,
    ) -> RunFuture<'a, Merge>;
    /// Take the pull request out of the merge queue: done only once the forge says so.
    fn leave_queue(&self, number: u64) -> RunFuture<'_, ()>;
    /// Whether it owes the approval of a person.
    fn owes_approval(&self, number: u64) -> RunFuture<'_, bool>;
}

/// What the owner's run allows now.
#[derive(Clone, Copy)]
pub struct May<'a> {
    pub merge: bool,
    /// It is asked at each look, and right before the merge.
    pub stopped: Stopped<'a>,
}

impl May<'_> {
    /// Nobody knows whether anything may merge when that can't be read, so nothing does.
    fn stopped(&self) -> Result<Option<String>, Failure> {
        (self.stopped)().map_err(|why| Failure::new(FailureKind::Other, why))
    }
}

/// The owner as it calls.
#[derive(Clone, Copy, Debug)]
pub struct Own<'a> {
    pub token: &'a str,
    /// In seconds since 1970.
    pub now: i64,
    /// For how many seconds it has waited to merge.
    pub waited: u64,
}

/// What a reviewer agreed to.
#[derive(Clone, Copy, Debug)]
pub struct Agreed<'a> {
    pub number: u64,
    pub head: &'a str,
    /// Of the claim. Another one says that somebody else had it since.
    pub generation: u32,
}

/// How far the merge is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Landing {
    /// This session has no claim any more. It leaves the repair alone.
    NotMine,
    /// Look again later.
    Waiting(&'static str),
    /// The change isn't fit to be merged. Repair it, and have it reviewed again.
    Unfit(String),
    /// It was closed, or merged at another head: nothing is pushed to it any more.
    Gone(&'static str),
    /// The change is ready, and somebody else has to merge it.
    Ready(String),
    /// Merged. The run of the default branch decides.
    Merged { commit: String },
}

/// Change the record of the session `own`, which also renews it.
///
/// Returns `None` when the session has no claim.
///
/// # Errors
/// When GitHub can't be asked, or others keep changing the record.
pub async fn change_own(
    forge: &dyn RepairForge,
    own: Own<'_>,
    change: &(dyn Fn(&mut Claim) + Sync),
) -> Result<Option<Claim>, Failure> {
    for _ in 0..TRIES {
        let stored = forge.read_claim().await?;
        let Some(before) = parsed(stored.as_ref())?.filter(|claim| claim.is_owned_by(own.token))
        else {
            return Ok(None);
        };
        let mut next = before.clone();
        if let Some(owner) = &mut next.owner {
            owner.seen = own.now;
        }
        change(&mut next);
        let Some(known) = next.incidents.first().map(|one| one.first_red.clone()) else {
            return Ok(Some(before));
        };
        if next == before {
            return Ok(Some(before));
        }
        let commit = stored.as_ref().map(|stored| stored.commit.as_str());
        match write(forge, commit, Some(&next), &known).await? {
            ClaimWrite::Written => return Ok(Some(next)),
            ClaimWrite::Lost | ClaimWrite::Gone => {}
            ClaimWrite::Refused(why) => return Err(Failure::new(FailureKind::Denied, why)),
        }
    }
    Err(Failure::new(
        FailureKind::Conflict,
        "other sessions kept changing the claim on main's repair",
    ))
}

/// Leave the repair to the next session that asks. A ready change stays ready,
/// and the issues say first that nobody works on them.
///
/// # Errors
/// As [`change_own`].
pub async fn give_up(forge: &dyn RepairForge, own: Own<'_>) -> Result<Option<Claim>, Failure> {
    let stored = parsed(forge.read_claim().await?.as_ref())?;
    let Some(claim) = stored.filter(|claim| claim.is_owned_by(own.token)) else {
        return Ok(None);
    };
    filing::give_up(forge, &claim).await?;
    change_own(forge, own, &|claim| {
        claim.owner = None;
        if let Repair::Waiting { taken, .. } = &mut claim.repair {
            *taken = false;
        }
    })
    .await
}

/// Take the repair of the session `own` from its agent, which fell silent, for another one.
///
/// The claim stays, and the next change needs a branch and a review of its own. Whether
/// that is done: a merge that is asked for is waited for first, and one that happened
/// stands.
///
/// # Errors
/// As [`change_own`].
pub async fn replace_agent(
    forge: &dyn RepairForge,
    changes: &dyn LandForge,
    own: Own<'_>,
) -> Result<bool, Failure> {
    let stored = parsed(forge.read_claim().await?.as_ref())?;
    let Some(claim) = stored.filter(|claim| claim.is_owned_by(own.token)) else {
        return Ok(true);
    };
    match &claim.repair {
        Repair::Verifying { .. } => return Ok(true),
        Repair::Submitted { change } => {
            let look = changes.look(change.number, Some(own.waited)).await?;
            // The next `enter` finds the merge and writes it down.
            if matches!(look.now, ChangeNow::Merged { .. }) {
                return Ok(true);
            }
            if look.is_queued {
                return Ok(false);
            }
        }
        Repair::Working | Repair::Waiting { .. } => {}
    }
    let is_same = |now: &Claim| now.repair == claim.repair && now.generation == claim.generation;
    let now = change_own(forge, own, &|now| {
        if is_same(now) {
            now.start_over();
        }
    })
    .await?;
    Ok(now.is_none_or(|now| now.generation != claim.generation))
}

/// Take what the session `own` submitted out of the merge queue, and leave it ready for
/// others: no agent of its run may be left that asks [`land`] again.
///
/// Of a claim that nobody has any more, only the change `reviewed` is its own. What the
/// record says of a change doesn't tell whether the queue has it. One that it calls ready
/// for others stays there, and that is an error.
///
/// # Errors
/// As [`land`]. It may merge then.
pub async fn withdraw(
    forge: &dyn RepairForge,
    changes: &dyn LandForge,
    own: Own<'_>,
    reviewed: u64,
) -> Result<(), Failure> {
    let Some(claim) = parsed(forge.read_claim().await?.as_ref())? else {
        return Ok(());
    };
    let (Repair::Submitted { change } | Repair::Waiting { change, .. }) = &claim.repair else {
        return Ok(());
    };
    let is_left = claim.owner.is_none() && change.number == reviewed;
    if !is_left && !claim.is_owned_by(own.token) {
        return Ok(());
    }
    if changes
        .look(change.number, Some(own.waited))
        .await?
        .is_queued
    {
        if matches!(claim.repair, Repair::Waiting { .. }) {
            let why = format!(
                "pull request {} is in the queue, and a person may have put it there",
                change.number
            );
            return Err(Failure::new(FailureKind::Conflict, why));
        }
        changes.leave_queue(change.number).await?;
        hand_over(forge, own, change.clone(), String::new(), claim.generation).await?;
    }
    Ok(())
}

/// Whether `look` is the change that the owner of `claim` made, or took over.
///
/// # Errors
/// What is wrong with it.
pub fn check_change(claim: &Claim, number: u64, look: &Look) -> Result<(), String> {
    let known = match &claim.repair {
        Repair::Waiting { change, .. } | Repair::Submitted { change } => Some(change.number),
        Repair::Working | Repair::Verifying { .. } => None,
    };
    if let Some(known) = known.filter(|known| *known != number) {
        return Err(format!("the claim is for pull request {known}"));
    }
    if !look.is_ours {
        return Err("it doesn't go from this repository to its default branch".to_owned());
    }
    // The record names the change of an earlier owner by its number.
    if known.is_none() && claim.branch().as_ref() != Some(&look.branch) {
        return Err(format!("{} is not this repair's branch", look.branch));
    }
    if look.is_draft {
        return Err("it is a draft".to_owned());
    }
    Ok(())
}

/// Do the next step towards the merge of what a reviewer `agreed` to. The caller
/// repeats it while it says `Waiting`. With `is_last` it won't, so a change whose
/// checks still run is left to others.
///
/// # Errors
/// When GitHub can't be asked. The claim then stands as it was written last.
pub async fn land(
    forge: &dyn RepairForge,
    changes: &dyn LandForge,
    own: Own<'_>,
    agreed: Agreed<'_>,
    may: May<'_>,
    is_last: bool,
) -> Result<Landing, Failure> {
    let stored = forge.read_claim().await?;
    let Some(claim) = parsed(stored.as_ref())?.filter(|claim| claim.is_owned_by(own.token)) else {
        return Ok(Landing::NotMine);
    };
    if let Repair::Verifying { merge_commit } = claim.repair {
        return Ok(Landing::Merged {
            commit: merge_commit,
        });
    }
    if claim.generation != agreed.generation {
        return outdated(changes, own, agreed.number).await;
    }
    let Agreed { number, head, .. } = agreed;
    let look = changes.look(number, Some(own.waited)).await?;
    if let Err(why) = check_change(&claim, number, &look) {
        return Ok(Landing::Unfit(why));
    }
    let change = Change {
        number,
        head: head.to_owned(),
    };
    let is_submitted = claim.repair
        == Repair::Submitted {
            change: change.clone(),
        };
    match &look.now {
        ChangeNow::Merged { head: at, commit } if at == head => {
            return merged(forge, own, &change, commit).await;
        }
        ChangeNow::Open { head: at } if at == head => {}
        ChangeNow::Open { head: at } => {
            return Ok(Landing::Unfit(format!("nobody has reviewed {at}")));
        }
        ChangeNow::Merged { .. } => {
            return gone(
                forge,
                own,
                agreed.generation,
                "it was merged at another head",
            )
            .await;
        }
        ChangeNow::Closed => {
            return gone(forge, own, agreed.generation, "somebody closed it").await;
        }
    }
    let stopped = may.stopped()?;
    if is_submitted && look.is_queued {
        if let Some(why) = stopped {
            changes.leave_queue(number).await?;
            return hand_over(forge, own, change, why, agreed.generation).await;
        }
        return wait(forge, own, &claim, "for the merge queue").await;
    }
    if let Some(Obstacle::Conflict(why) | Obstacle::Behind(why)) = look.obstacle {
        return Ok(Landing::Unfit(why));
    }
    if let Checks::Failed(names) = look.checks {
        return Ok(Landing::Unfit(format!("failed: {}", names.join(", "))));
    }
    if let Some(why) = stopped {
        return hand_over(forge, own, change, why, agreed.generation).await;
    }
    // Asking again and again could put it into the queue for ever.
    if is_submitted {
        let why = "GitHub didn't merge it, or took it out of the queue";
        return hand_over(forge, own, change, why.to_owned(), agreed.generation).await;
    }
    if look.checks == Checks::Waiting && is_last {
        let why = "its checks haven't ended";
        return hand_over(forge, own, change, why.to_owned(), agreed.generation).await;
    }
    if look.checks == Checks::Waiting {
        return wait(forge, own, &claim, "for GitHub to allow the merge").await;
    }
    if !may.merge {
        let why = "this run may not merge".to_owned();
        return hand_over(forge, own, change, why, agreed.generation).await;
    }
    // Written first: whoever comes after a crash asks GitHub what happened.
    let repair = Repair::Submitted {
        change: change.clone(),
    };
    if set(forge, own, &change, repair, Some(agreed.generation))
        .await?
        .is_none()
    {
        return Ok(Landing::NotMine);
    }
    match changes.merge(number, head, may.stopped).await? {
        Merge::Merged { commit } => merged(forge, own, &change, &commit).await,
        Merge::Asked => Ok(Landing::Waiting("for GitHub to merge it")),
        Merge::Refused(why) => hand_over(forge, own, change, why, agreed.generation).await,
    }
}

/// The answer to an agreement of a generation before: of a change that isn't open, as after
/// [`gone`] whose answer was lost, and of any other.
async fn outdated(changes: &dyn LandForge, own: Own<'_>, number: u64) -> Result<Landing, Failure> {
    let look = changes.look(number, Some(own.waited)).await?;
    if !matches!(look.now, ChangeNow::Open { .. }) {
        return Ok(Landing::Gone("it was closed or merged before"));
    }
    let why = "nobody has reviewed it since this session has the claim";
    Ok(Landing::Unfit(why.to_owned()))
}

/// What the change was is over for `why`, so the next one needs a branch of its own. That
/// of a change which the claim names is renewed where the claim is read next.
async fn gone(
    forge: &dyn RepairForge,
    own: Own<'_>,
    generation: u32,
    why: &'static str,
) -> Result<Landing, Failure> {
    change_own(forge, own, &|claim| {
        if claim.generation == generation && claim.repair == Repair::Working {
            claim.start_over();
        }
    })
    .await?;
    Ok(Landing::Gone(why))
}

/// Leave a ready change to a session that may merge it, or to a person.
async fn hand_over(
    forge: &dyn RepairForge,
    own: Own<'_>,
    change: Change,
    why: String,
    generation: u32,
) -> Result<Landing, Failure> {
    let repair = Repair::Waiting {
        change: change.clone(),
        taken: false,
    };
    let is_mine = set(forge, own, &change, repair, Some(generation))
        .await?
        .is_some();
    Ok(if is_mine {
        Landing::Ready(why)
    } else {
        Landing::NotMine
    })
}

async fn merged(
    forge: &dyn RepairForge,
    own: Own<'_>,
    change: &Change,
    commit: &str,
) -> Result<Landing, Failure> {
    let repair = Repair::Verifying {
        merge_commit: commit.to_owned(),
    };
    // The merge stands, whoever has the claim now, and that one finds it.
    set(forge, own, change, repair, None).await?;
    Ok(Landing::Merged {
        commit: commit.to_owned(),
    })
}

/// Set how far the repair with `change` is. It is for every failure known when
/// it became ready that no earlier merge repairs; [`Claim`] tells what failed later. With a `generation` nothing is
/// set, and nothing returned, once the repair was started over.
async fn set(
    forge: &dyn RepairForge,
    own: Own<'_>,
    change: &Change,
    repair: Repair,
    generation: Option<u32>,
) -> Result<Option<Claim>, Failure> {
    let is_over = |claim: &Claim| generation.is_some_and(|own| own != claim.generation);
    let now = change_own(forge, own, &|claim| {
        if is_over(claim) {
            return;
        }
        let is_known = matches!(&claim.repair,
            Repair::Waiting { change: known, .. } | Repair::Submitted { change: known }
                if known == change);
        if !is_known {
            for incident in &mut claim.incidents {
                // One with a merge hasn't failed since, and has its own proof.
                incident.in_repair |= incident.merge_commits.is_empty();
            }
        }
        claim.repair = repair.clone();
    })
    .await?;
    Ok(now.filter(|claim| !is_over(claim)))
}

async fn wait(
    forge: &dyn RepairForge,
    own: Own<'_>,
    claim: &Claim,
    what: &'static str,
) -> Result<Landing, Failure> {
    let seen = claim.owner.as_ref().map_or(0, |owner| owner.seen);
    if own.now.abs_diff(seen) >= RENEW_AFTER_SECONDS
        && change_own(forge, own, &|_| {}).await?.is_none()
    {
        return Ok(Landing::NotMine);
    }
    Ok(Landing::Waiting(what))
}

#[cfg(test)]
mod tests;
