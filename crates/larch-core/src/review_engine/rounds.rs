//! What a child's review needs next, and what it leaves (#9556).
//!
//! Both follow from its records alone, whoever wrote them: an owner that takes
//! over and a new session find the same round. Nobody gives a round's number.
//!
//! A child has a search, a check of its repairs and, as the last resort, one
//! more. Only a repair opens the next round, so a claim that was filed or
//! discarded opens none, and neither does a retry, a stand-in or a wait.

use super::{
    call::{CallId, Duty},
    checked::Checked,
    claims::{Inventory, Sorting},
    conversation::role,
    discussion::Sources,
    left::{Carried, Cause, Gap, LastRepair, Left},
    panel::{Level, ROLES, Right},
    position::{Positions, View, Wording},
    record::{Fault, Record, RecordRef, write},
    repairs::{Answer, Due, Push, Repairs},
    settled::{Disagreement, Item, Settled, Settlement, Stand},
    subject::{ClaimRef, Commit, Place, Revision, Unit},
};

/// The rounds that a child's review may have.
pub const ROUNDS: u8 = 3;

/// What one round has on record.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Round {
    /// The check of the last round's repairs, which opens every round but the
    /// first.
    pub checked: Option<Checked>,
    pub claims: Option<Inventory>,
    pub settlement: Option<Settlement>,
    /// Each push that answered something, in order. A round has one that
    /// repairs, and only the last round can have more.
    pub repairs: Vec<Push>,
    /// The assignments of a finder that was out.
    pub gaps: Vec<Gap>,
}

/// The records of one child's review.
pub struct History<'a> {
    /// The first round's place.
    pub place: &'a Place,
    /// Every round that has begun, in order.
    pub rounds: &'a [Round],
    pub positions: &'a dyn Fn(&RecordRef) -> Result<Positions, Fault>,
}

/// The next operation, with the round it belongs to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// The reviewers read the change.
    Search,
    /// The frontier reviewer checks the repairs of the round before.
    Check { round: u8 },
    /// The new claims go to the judge.
    Sort { round: u8 },
    /// The negotiators settle what the judge kept.
    Settle { round: u8 },
    /// All of this is repaired in one push.
    Repair { round: u8, due: Vec<Due> },
    /// The review has ended in agreement.
    Agree { round: u8 },
}

impl Next {
    /// Refuse a call that isn't of this operation, such as one of a round that
    /// the review doesn't have.
    ///
    /// # Errors
    /// Says that nothing asks for the call.
    pub fn admit(&self, call: &CallId) -> Result<(), String> {
        let (round, duties): (u8, &[Duty]) = match self {
            Self::Search => (1, &[Duty::Search]),
            Self::Check { round } => (*round, &[Duty::Check]),
            Self::Sort { round } => (*round, &[Duty::Sort, Duty::Join]),
            Self::Settle { round } => (*round, &[Duty::Position, Duty::Discuss]),
            Self::Repair { round, .. } => (*round, &[]),
            Self::Agree { round } => (*round, &[Duty::Confirm]),
        };
        if call.place.round == round && duties.contains(&call.duty) {
            Ok(())
        } else {
            Err(format!("{call}: the review has no use for it now"))
        }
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
        if last.repairs.iter().any(Push::needs_check) && round < ROUNDS {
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
        let mut due = match (&of.checked, self.repaired_before(round)) {
            (Some(checked), Some(repairs)) => checked.still_due(repairs),
            _ => Vec::new(),
        };
        if let (Some(settlement), Some(inventory)) = (&of.settlement, &of.claims) {
            let sources = Sources {
                inventory,
                positions: self.positions,
            };
            for item in &settlement.items {
                due.extend(Due::of(item, &sources)?);
            }
        }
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
    /// the defect is back, and is due under the conditions it had. A claim that
    /// was split is in several items.
    fn returned(&self, claim: &ClaimRef) -> Result<Vec<Due>, String> {
        let of = usize::from(claim.place.round).checked_sub(1);
        let Some(of) = of.and_then(|before| self.rounds.get(before)) else {
            return Err(format!("{} has no claims", claim.place));
        };
        let (Some(settlement), Some(inventory)) = (&of.settlement, &of.claims) else {
            return Ok(Vec::new());
        };
        let sources = Sources {
            inventory,
            positions: self.positions,
        };
        let mut due = Vec::new();
        for item in &settlement.items {
            if item.claims.contains(claim) {
                due.extend(Due::of(item, &sources)?);
            }
        }
        Ok(due)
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

    /// Whether the last push of the round before opened `round`.
    fn opened(&self, round: u8) -> bool {
        let before = usize::from(round).checked_sub(2);
        let last = before.and_then(|it| self.rounds.get(it)?.repairs.last());
        last.is_some_and(Push::needs_check)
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
            let repairs = (self.repaired_before(round).filter(|_| self.opened(round)))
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
        if let Some(claims) = &of.claims {
            let before: Vec<Inventory> = (self.rounds[..usize::from(round) - 1].iter())
                .filter_map(|it| it.claims.clone())
                .collect();
            let raised = of.checked.as_ref().map(|it| it.inventory(&before));
            let own = raised.transpose()?.is_none_or(|raised| {
                Inventory {
                    sorting: claims.sorting.clone(),
                    ..raised
                } == *claims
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
        if round < ROUNDS && earlier.iter().any(Push::needs_check) {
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
        let last = self.rounds.last().ok_or("nobody reviewed anything")?;
        let claims = last.claims.as_ref().ok_or("nobody reviewed anything")?;
        let mut repairs = Vec::new();
        for push in last.repairs.iter().filter(|it| it.needs_check()) {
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

    /// Every disagreement of every round, its texts in full.
    fn disagreements(&self) -> Result<Vec<Carried>, String> {
        let mut all = Vec::new();
        for round in self.rounds {
            let (Some(settlement), Some(inventory)) = (&round.settlement, &round.claims) else {
                continue;
            };
            let sources = Sources {
                inventory,
                positions: self.positions,
            };
            all.extend(disagreements(settlement, &sources)?);
        }
        Ok(all)
    }
}

/// Every disagreement that `settlement` leaves, its texts in full.
///
/// # Errors
/// A text that `sources` lack.
pub fn disagreements(
    settlement: &Settlement,
    sources: &Sources<'_>,
) -> Result<Vec<Carried>, String> {
    let apart = settlement.items.iter();
    let apart = apart.filter_map(|it| Some((it, it.disagreement.as_ref()?)));
    apart
        .map(|(item, apart)| carried(item, apart, sources))
        .collect()
}

/// What the round still lacks before its repairs, `None` when all is settled.
fn unread(round: u8, of: &Round) -> Result<Option<Next>, String> {
    if round > 1 && of.checked.is_none() {
        return Ok(Some(Next::Check { round }));
    }
    let Some(claims) = &of.claims else {
        return Ok(Some(if round > 1 {
            Next::Sort { round }
        } else {
            Next::Search
        }));
    };
    // Without it there is no review, whatever a proposer found.
    if !claims.answered.iter().any(is_frontier) {
        return Err("no frontier reviewer answered".to_owned());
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
        return Ok(Some(Next::Sort { round }));
    }
    let open = of.settlement.is_none() && claims.needs_discussion()?;
    Ok(open.then_some(Next::Settle { round }))
}

/// `item`'s disagreement as another session reads it, which has none of the
/// records that a wording may refer to.
fn carried(item: &Item, apart: &Disagreement, sources: &Sources<'_>) -> Result<Carried, String> {
    let full = |wording: &Wording| {
        let text = sources.condition(wording)?;
        Ok::<_, String>(Wording::Text(Box::new(text)))
    };
    let mut views = Vec::new();
    for stand in &apart.views {
        let view = match &stand.view {
            View::Repair {
                severity,
                condition,
            } => View::Repair {
                severity: *severity,
                condition: full(condition)?,
            },
            other => other.clone(),
        };
        views.push(Stand {
            view,
            ..stand.clone()
        });
    }
    let outcome = match &item.outcome {
        Settled::Repair {
            severity,
            condition,
            choice,
        } => Settled::Repair {
            severity: *severity,
            condition: full(condition)?,
            choice: choice.clone(),
        },
        other => other.clone(),
    };
    let about = item.claims.iter().filter_map(|of| {
        let claims = &sources.inventory.claims;
        let claim = claims.iter().find(|claim| claim.id == of.claim)?;
        Some(format!("{}: {}", claim.at, claim.title))
    });
    Ok(Carried {
        item: item.id.clone(),
        about: about.collect(),
        outcome,
        disagreement: Disagreement {
            views,
            ..apart.clone()
        },
    })
}
