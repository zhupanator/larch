//! What a child's review needs next, and what it leaves (#9556).
//!
//! Both follow from its records alone, whoever wrote them: an owner that takes
//! over and a new session find the same round. Nobody gives a round's number.
//!
//! A child has a search, a check of its repairs beside a search of what they changed
//! and, as the last resort, one more check (#10762). Only a repair opens the next
//! round, so a claim that was filed or left opens none, and neither does a retry, a
//! stand-in or a wait. What opens the third one is [`Opens`]'s to say.

use super::{
    call::{CallId, Duty},
    checked::{Checked, Dispute},
    claims::{Inventory, Sorting},
    conversation::role,
    division::{uninformed, unsearched},
    left::{Carried, Cause, Gap, LastRepair, Left},
    panel::{Level, ROLES, Right},
    record::{Record, RecordRef, write},
    repairs::{Answer, Due, Push, Repairs},
    settled::{Contest, Settlement},
    settling::item_id,
    subject::{ClaimRef, Commit, FindingRef, ItemId, Place, Revision, Severity, Unit},
};
use std::{collections::BTreeSet, fmt};

/// The rounds that a child's review may have.
pub const ROUNDS: u8 = 3;

/// The last of them in which somebody searches: the first round the whole change, and
/// this one what changed since.
pub const LAST_SEARCH: u8 = 2;

/// What one round has on record.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Round {
    /// The check of the last round's repairs, which opens every round but the
    /// first.
    pub checked: Option<Checked>,
    /// What the author disputes of it.
    pub dispute: Option<Dispute>,
    /// The check after that.
    pub rechecked: Option<Checked>,
    pub claims: Option<Inventory>,
    /// The newest one, after the owner's contest if there was one.
    pub settlement: Option<Settlement>,
    /// What the owner contests of it.
    pub contest: Option<Contest>,
    /// Each push that answered something, in order. A round has one that
    /// repairs, and only the last round can have more.
    pub repairs: Vec<Push>,
    /// The assignments of a finder that was out.
    pub gaps: Vec<Gap>,
}

impl Round {
    /// The check of the last round's repairs as it stands.
    #[must_use]
    pub const fn verdicts(&self) -> Option<&Checked> {
        match &self.rechecked {
            Some(checked) => Some(checked),
            None => self.checked.as_ref(),
        }
    }
}

/// Why a push opens the round after its own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Opens {
    /// The first round was repaired.
    Repairs,
    /// The repair of something severe was not complete, and is made again.
    Incomplete(ItemId),
    /// Something severe that the round itself found was repaired.
    Severe(ItemId),
    /// A failed job or a conflict was repaired by another change than the reviewed one.
    Outside(Cause),
}

impl fmt::Display for Opens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repairs => write!(f, "what the first search found was repaired"),
            Self::Incomplete(id) => write!(f, "the repair of the severe {id} was incomplete"),
            Self::Severe(id) => write!(f, "the severe {id} was found late and repaired"),
            Self::Outside(cause) => write!(f, "{cause} was repaired with a change"),
        }
    }
}

impl Opens {
    /// Whether and why `push`, one of the round `round` that holds `of`, opens the next.
    fn of(round: u8, of: &Round, push: &Push) -> Option<Self> {
        if round >= ROUNDS || !push.needs_check() {
            return None;
        }
        if round < LAST_SEARCH {
            return Some(Self::Repairs);
        }
        let fixed = || {
            (push.repairs.due.iter().zip(&push.repairs.answers))
                .filter(|(_, answer)| matches!(answer, Answer::Fixed(_)))
                .map(|(due, _)| due)
        };
        let severe = fixed()
            .filter(|due| due.severity == Severity::Critical)
            .find_map(|due| due.cause.item());
        if let Some(id) = severe {
            let is_open = (of.verdicts().iter().flat_map(|it| &it.verdicts))
                .any(|it| !it.done && it.cause.item() == Some(id));
            return Some(if is_open {
                Self::Incomplete(id.clone())
            } else {
                Self::Severe(id.clone())
            });
        }
        let is_changed = !push.changes.iter().all(|it| it.equivalent);
        let outside = fixed().find(|due| due.cause.item().is_none());
        (outside.filter(|_| is_changed)).map(|due| Self::Outside(due.cause.clone()))
    }
}

/// The records of one child's review.
pub struct History<'a> {
    /// The first round's place.
    pub place: &'a Place,
    /// Every round that has begun, in order.
    pub rounds: &'a [Round],
}

/// The next operation, with the round it belongs to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// The reviewers read the change.
    Search,
    /// The frontier reviewer checks the repairs of the round before. In the second round
    /// another conversation of it searches what changed since the first, at the same time.
    Check { round: u8 },
    /// The two voices settle the new claims.
    Settle { round: u8 },
    /// All of this is repaired in one push.
    Repair { round: u8, due: Vec<Due> },
    /// The review has ended in agreement.
    Agree { round: u8 },
}

impl Round {
    /// Its claims with the outcome that counts after a contest, for a reader.
    #[must_use]
    pub fn as_settled(&self) -> Option<Inventory> {
        let claims = self.claims.as_ref()?;
        Some(claims.as_settled(self.settlement.as_ref()))
    }
}

/// Whether `call` is the frontier reviewer's, or one of a stand-in that says
/// whom it stands for. By itself a substitute has no part in the review.
pub(super) fn is_frontier(call: &CallId) -> bool {
    let own = ROLES.iter().find(|own| own.id == role(call).as_str());
    own.is_some_and(|own| own.may(Right::Check) && own.covers.is_none())
}

fn name<T: Record>(record: &T) -> Result<RecordRef, String> {
    Ok(RecordRef::of(record, &write(record)?))
}

impl History<'_> {
    fn at(&self, round: u8) -> Place {
        Place {
            round,
            ..self.place.clone()
        }
    }

    /// Every round with its number.
    fn numbered(&self) -> impl Iterator<Item = (u8, &Round)> {
        (1..).zip(self.rounds)
    }

    /// The operation that is due. `outside` are the failed jobs and conflicts
    /// that nobody has answered yet at the present head. One that comes up while
    /// a round is open is repaired with what the round found.
    ///
    /// # Errors
    /// Records that don't follow from each other: one of another review or
    /// round, a repair that leaves out something due, a round that nothing
    /// opened, and a fourth one.
    pub fn next(&self, outside: &[Due]) -> Result<Next, String> {
        self.verify()?;
        let Some((round, last)) = self.numbered().last() else {
            return Ok(Next::Search);
        };
        if let Some(next) = unread(round, last)? {
            return Ok(next);
        }
        if (last.repairs.iter()).any(|push| Opens::of(round, last, push).is_some()) {
            return Ok(Next::Check { round: round + 1 });
        }
        let mut due = if last.repairs.is_empty() {
            self.due(round, last)?
        } else {
            Vec::new()
        };
        // What failed its check may be red as well. It is asked for once, under
        // the condition it had.
        let known = due.len();
        for one in outside {
            if due[..known].iter().all(|it| it.cause != one.cause) {
                due.push(one.clone());
            }
        }
        Ok(if due.is_empty() {
            Next::Agree { round }
        } else {
            Next::Repair { round, due }
        })
    }

    /// What the round's check and settlement ask to repair: first what isn't
    /// done, under the condition it had.
    pub(super) fn due(&self, round: u8, of: &Round) -> Result<Vec<Due>, String> {
        let mut due = match (of.verdicts(), self.repaired_before(round)) {
            (Some(checked), Some(repairs)) => checked.still_due(repairs),
            _ => Vec::new(),
        };
        let settled = of.settlement.iter().flat_map(|it| &it.items);
        due.extend(settled.filter_map(Due::of));
        for known in of.claims.iter().flat_map(|claims| &claims.known) {
            for back in self.returned(&known.claim)? {
                if due.iter().all(|it| it.cause != back.cause) {
                    due.push(back);
                }
            }
        }
        Ok(due)
    }

    /// What was settled to repair for `claim`, which a later round found again:
    /// the defect is back, and is due under the conditions it had.
    fn returned(&self, claim: &ClaimRef) -> Result<Vec<Due>, String> {
        let of = usize::from(claim.place.round).checked_sub(1);
        let Some(of) = of.and_then(|before| self.rounds.get(before)) else {
            return Err(format!("{} has no claims", claim.place));
        };
        let items = of.settlement.iter().flat_map(|it| &it.items);
        let own = items.filter(|it| it.claims.contains(claim));
        Ok(own.filter_map(Due::of).collect())
    }

    /// The repairs of the round before `round`.
    fn repaired_before(&self, round: u8) -> Option<&Repairs> {
        let before = usize::from(round).checked_sub(2)?;
        self.rounds
            .get(before)?
            .repairs
            .last()
            .map(|it| &it.repairs)
    }

    /// Why the last push of the round before opened `round`, `None` when it didn't.
    #[must_use]
    pub fn opened(&self, round: u8) -> Option<Opens> {
        let before = self.rounds.get(usize::from(round).checked_sub(2)?)?;
        Opens::of(round - 1, before, before.repairs.last()?)
    }

    fn verify(&self) -> Result<(), String> {
        if !matches!(self.place.unit, Unit::Child { .. }) || self.place.round != 1 {
            return Err(format!("{} begins no child's review", self.place));
        }
        if self.rounds.len() > usize::from(ROUNDS) {
            return Err(format!("a review has at most {ROUNDS} rounds"));
        }
        for (round, of) in self.numbered() {
            let place = self.at(round);
            (self.fits(round, &place, of)).map_err(|why| format!("{place}: {why}"))?;
        }
        Ok(())
    }

    /// Whether the records of one round follow from those before.
    fn fits(&self, round: u8, place: &Place, of: &Round) -> Result<(), String> {
        if round > 1 {
            let repairs = (self
                .repaired_before(round)
                .filter(|_| self.opened(round).is_some()))
            .ok_or("no repair of the round before opened it")?;
            if let Some(checked) = &of.checked
                && (checked.repairs != name(repairs)?
                    || checked.call.place != *place
                    || !is_frontier(&checked.call))
            {
                return Err("its check isn't one of the last repairs".to_owned());
            }
            if (of.checked.as_ref()).is_some_and(|it| it.revisions != repairs.revisions) {
                return Err("its check read other commits than the repairs".to_owned());
            }
        }
        let opened = of.checked.is_some() == (round > 1);
        fits_dispute(place, of)?;
        if let Some(claims) = &of.claims {
            let before: Vec<Inventory> = (self.rounds[..usize::from(round) - 1].iter())
                .filter_map(Round::as_settled)
                .collect();
            let raised = of.checked.as_ref().map(|it| it.inventory(&before));
            let own = raised.transpose()?.is_none_or(|raised| {
                if round > LAST_SEARCH {
                    let sorting = claims.sorting.clone();
                    return Inventory { sorting, ..raised } == *claims;
                }
                // A search found the others.
                let found = |it: &Inventory| -> BTreeSet<FindingRef> {
                    let known = it.known.iter().map(|it| &it.from);
                    let claims = it.claims.iter().flat_map(|it| &it.from);
                    claims.chain(known).cloned().collect()
                };
                claims.revisions == raised.revisions
                    && (raised.answered.iter()).all(|it| claims.answered.contains(it))
                    && found(&raised).is_subset(&found(claims))
            });
            if !opened || claims.place != *place || !own {
                return Err("its claims aren't those that it raised".to_owned());
            }
        }
        if let Some(settlement) = &of.settlement {
            let claims = of.claims.as_ref().map(name).transpose()?;
            if settlement.place != *place || claims.as_ref() != Some(&settlement.claims) {
                return Err("its settlement is of other claims".to_owned());
            }
        }
        let Some(first) = of.repairs.first() else {
            return Ok(());
        };
        if unread(round, of)?.is_some() {
            return Err("it was repaired before its claims were settled".to_owned());
        }
        let asked = &first.repairs.due;
        if let Some(due) = (self.due(round, of)?.iter()).find(|due| !asked.contains(due)) {
            return Err(format!("its repairs leave out {}", due.cause));
        }
        if of.repairs.iter().any(|it| it.repairs.place != *place) {
            return Err("its repairs are another round's".to_owned());
        }
        let (_, earlier) = of.repairs.split_last().unwrap_or((first, &[]));
        if (earlier.iter()).any(|push| Opens::of(round, of, push).is_some()) {
            return Err("it was repaired twice without a check between".to_owned());
        }
        let mut before = of.claims.as_ref().map(|it| it.revisions.as_slice());
        let mut done: Vec<(&Cause, &Commit)> = Vec::new();
        for push in &of.repairs {
            push.check()?;
            push.follows(before.unwrap_or_default())?;
            before = Some(&push.repairs.revisions);
            for (due, answer) in push.repairs.due.iter().zip(&push.repairs.answers) {
                if let Answer::Fixed(fix) = answer {
                    let one = (&due.cause, &fix.commit);
                    if done.contains(&one) {
                        return Err(format!(
                            "{} failed again after {}, and that commit is named as its repair once more",
                            one.0, one.1
                        ));
                    }
                    done.push(one);
                }
            }
        }
        Ok(())
    }

    /// What the review leaves, once it has ended.
    ///
    /// # Errors
    /// A review that hasn't ended.
    pub fn left(&self) -> Result<Left, String> {
        let Next::Agree { round } = self.next(&[])? else {
            return Err("the review hasn't ended".to_owned());
        };
        let mut repairs = Vec::new();
        for (number, of) in self.numbered() {
            let claims = of.claims.as_ref().ok_or("nobody reviewed anything")?;
            // The one that opened the next round was checked there.
            let unchecked = (of.repairs.iter())
                .filter(|it| it.needs_check() && Opens::of(number, of, it).is_none());
            for push in unchecked {
                for (due, answer) in push.repairs.due.iter().zip(&push.repairs.answers) {
                    if let Answer::Fixed(fix) = answer {
                        repairs.push(LastRepair {
                            due: due.clone(),
                            fix: (**fix).clone(),
                            reviewed: claims.revisions.clone(),
                            changes: push.changes.clone(),
                        });
                    }
                }
            }
        }
        let revisions = self.revisions().ok_or("nobody reviewed anything")?;
        Ok(Left {
            place: self.at(round),
            revisions: revisions.to_vec(),
            repairs,
            disagreements: self.disagreements()?,
            open: Vec::new(),
            gaps: (self.rounds.iter())
                .flat_map(|it| it.gaps.clone())
                .collect(),
        })
    }

    /// Where the last round's reviewers or its last push left each PR.
    #[must_use]
    pub fn revisions(&self) -> Option<&[Revision]> {
        let last = self.rounds.last()?;
        let pushed = last.repairs.last().map(|it| &it.repairs.revisions);
        let read = || last.claims.as_ref().map(|it| &it.revisions);
        pushed.or_else(read).map(Vec::as_slice)
    }

    /// Every disagreement of every round, and what the voices left together: the final
    /// review reads both.
    fn disagreements(&self) -> Result<Vec<Carried>, String> {
        let mut all = Vec::new();
        for of in self.rounds {
            if let (Some(settlement), Some(inventory)) = (&of.settlement, &of.claims) {
                all.extend(disagreements(settlement, inventory));
            }
            // After what its owner contested, as it was settled then.
            let Some(inventory) = of.as_settled() else {
                continue;
            };
            for group in inventory.routed()?.left {
                let item = item_id(&inventory.place, &group.claims[0])?;
                if all.iter().all(|it: &Carried| it.item != item) {
                    all.push(Carried::left(item, group, &inventory));
                }
            }
        }
        Ok(all)
    }
}

/// Every item of `settlement` on which the voices ended apart. `inventory` has its
/// claims.
pub fn disagreements<'a>(
    settlement: &'a Settlement,
    inventory: &'a Inventory,
) -> impl Iterator<Item = Carried> + 'a {
    let items = settlement.items.iter();
    items.filter_map(|item| Carried::of(item, inventory))
}

/// Whether what the author disputes of the check in `of`, and the check after it, go on
/// from that check.
fn fits_dispute(place: &Place, of: &Round) -> Result<(), String> {
    let Some(dispute) = &of.dispute else {
        return (of.rechecked.is_none())
            .then_some(())
            .ok_or_else(|| "its check was made again, and nobody disputed it".to_owned());
    };
    let checked = of
        .checked
        .as_ref()
        .ok_or("a check is disputed that isn't there")?;
    if dispute.place != *place || dispute.checked != name(checked)? {
        return Err("another check than its own is disputed".to_owned());
    }
    let is_open =
        |id: &ItemId| (checked.verdicts.iter()).any(|it| !it.done && it.cause.item() == Some(id));
    if let Some(one) = dispute.items.iter().find(|it| !is_open(&it.item)) {
        return Err(format!(
            "{} is disputed, and no check calls it open",
            one.item
        ));
    }
    let Some(again) = &of.rechecked else {
        return Ok(());
    };
    if again.dispute != Some(name(dispute)?) || checked.after(dispute, again)? != *again {
        return Err("the check after the dispute doesn't go on from the first".to_owned());
    }
    Ok(())
}

/// What the round still lacks before its repairs, `None` when all is settled.
fn unread(round: u8, of: &Round) -> Result<Option<Next>, String> {
    let is_checked = of.checked.is_some() && (round > LAST_SEARCH || of.claims.is_some());
    if round > 1 && !is_checked {
        return Ok(Some(Next::Check { round }));
    }
    let Some(claims) = &of.claims else {
        return Ok(Some(if round > 1 {
            Next::Settle { round }
        } else {
            Next::Search
        }));
    };
    // Without it there is no review, whatever a proposer found.
    if !claims.answered.iter().any(is_frontier) {
        return Err("no frontier reviewer answered".to_owned());
    }
    let parts = || (claims.answered.iter()).filter(|it| it.duty == Duty::Search && is_frontier(it));
    if let Some(part) = unsearched(parts().map(|it| &it.assignment)).first() {
        return Err(format!("nobody searched part {part} of the change"));
    }
    if round == 1 && uninformed(parts().map(|it| &it.assignment)) {
        return Err("nobody searched for what the parts missed".to_owned());
    }
    if round == LAST_SEARCH && parts().next().is_none() {
        return Err("nobody searched what changed since the first round".to_owned());
    }
    // Another finder may be out, which is then on record.
    let finders = ROLES
        .iter()
        .filter(|own| own.level == Level::Child && own.finds());
    for finder in finders.filter(|_| round == 1) {
        let answered = claims
            .answered
            .iter()
            .any(|it| role(it).as_str() == finder.id);
        if !answered && !of.gaps.iter().any(|it| it.reviewer.as_str() == finder.id) {
            return Err(format!("{} didn't answer, and no gap says why", finder.id));
        }
    }
    if claims.sorting == Sorting::Pending {
        return Ok(Some(Next::Settle { round }));
    }
    let contest = of.contest.as_ref().map(name).transpose()?;
    let open = of
        .settlement
        .as_ref()
        .map_or_else(|| !claims.claims.is_empty(), |it| contest != it.contest);
    if open {
        return Ok(Some(Next::Settle { round }));
    }
    let is_disputed = of.dispute.is_some() != of.rechecked.is_some();
    Ok(is_disputed.then_some(Next::Check { round }))
}
