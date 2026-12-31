//! A role's work through an outage (#9555): the reviewer itself, then the one
//! that the panel's contract lets stand in, or a gap on record.
//!
//! Every rule here is fixed. An owner chooses no retry and no stand-in, and
//! can't turn a missing answer into one.

use super::driving::{Ended, Out, miss, missed, waits_for_login};
use larch_core::review_engine::{
    call::CallId,
    conversation::{Launched, Missed, RunsOn},
    left::Gap,
    panel::{Panel, Reviewer, Right},
    subject::Party,
};
use std::path::Path;

/// Whom a role's work may go to.
pub struct Cover<'a> {
    /// The directory of the role's conversation, which a stand-in shares.
    pub dir: &'a Path,
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a dyn Fn(&Reviewer) -> Result<RunsOn, Out>,
    /// Who wrote the change, or judges it beside this role. None of them
    /// stands in: one answer is never two judgments.
    pub takes_part: &'a [Party],
    /// The attempts that are left for the reviewer and for its stand-in, of
    /// [`ATTEMPTS`](larch_core::review_engine::conversation::ATTEMPTS) each. Neither is called without one.
    pub attempts: [u32; 2],
}

/// Why one is out that may not be called again.
const SPENT: &str = "it has no attempt left at this";

/// What became of a role's work. Only the first is an answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Covered<T> {
    Answered {
        answer: T,
        /// Whose work a stand-in did, and why that one was out.
        instead_of: Option<Missed>,
    },
    /// A proposer is out. The round goes on, with this on record.
    Gap(Gap),
    /// No independent frontier reviewer answered, nor a stand-in. There is no
    /// review and no agreement, and the session's outage procedure takes over.
    NoReviewer(Vec<Missed>),
    /// This reviewer has no login.
    SignedOut(Party),
    /// The next three as [`Ended`] has them: the same work is asked for again.
    Stopped,
    NotLaunched(String),
    Uncertain(Box<Launched>),
}

/// Makes the attempts of the reviewer that a call names, as
/// [`super::driving::drive`] does.
pub type Drive<'a, T> = dyn FnMut(&CallId, Result<&RunsOn, &Out>) -> Result<Ended<T>, String> + 'a;

/// Have the work of `call` answered: by its reviewer in two attempts, else by
/// its stand-in in two. `drive` makes the attempts of one reviewer.
///
/// All of it is one round, whoever answers. Asked for again it goes on from the
/// conversation's record before it looks at who can be called, so a finished
/// call isn't made again and its answer never becomes a gap.
///
/// # Errors
/// A reviewer without the right to the duty, a judge's duty, which has rules of
/// its own, and what `drive` refuses.
pub fn cover<T: AsRef<CallId>>(
    call: &CallId,
    with: &Cover<'_>,
    drive: &mut Drive<'_, T>,
) -> Result<Covered<T>, String> {
    let first = with.panel.asked(call)?;
    if first.role.may(Right::Sort) || call.stands_for.is_some() {
        return Err(format!("{call}: not a reviewer's own work"));
    }
    let why = if with.attempts[0] == 0 {
        SPENT.to_owned()
    } else {
        match attempt(call, first, with, drive)? {
            Tried::Done(covered) => return Ok(covered),
            Tried::Missed(why) => why,
        }
    };
    let first = record(with, call, why)?;
    let Some(second) = with.panel.substitute(&call.reviewer) else {
        return Ok(if call.duty.right() == Right::Propose {
            Covered::Gap(Gap {
                reviewer: call.reviewer.clone(),
                assignment: call.assignment.clone(),
                what: None,
                why: first.why,
            })
        } else {
            Covered::NoReviewer(vec![first])
        });
    };
    let stand_in = CallId {
        reviewer: Party::new(second.role.id)?,
        stands_for: Some(call.reviewer.clone()),
        ..call.clone()
    };
    with.panel.asked(&stand_in)?;
    let why = if with.takes_part.contains(&stand_in.reviewer) {
        "it takes part in this review already".to_owned()
    } else if with.attempts[1] == 0 {
        SPENT.to_owned()
    } else {
        match attempt(&stand_in, second, with, drive)? {
            Tried::Done(covered) => return Ok(covered),
            Tried::Missed(why) => why,
        }
    };
    let second = record(with, &stand_in, why)?;
    Ok(Covered::NoReviewer(vec![first, second]))
}

fn record(with: &Cover<'_>, call: &CallId, why: String) -> Result<Missed, String> {
    miss(with.dir, call, &why)?;
    Ok(Missed {
        call: call.clone(),
        why,
    })
}

enum Tried<T> {
    Done(Covered<T>),
    /// It is out, so that another may take the work.
    Missed(String),
}

fn attempt<T: AsRef<CallId>>(
    call: &CallId,
    reviewer: &Reviewer,
    with: &Cover<'_>,
    drive: &mut Drive<'_, T>,
) -> Result<Tried<T>, String> {
    let signed_out = || Tried::Done(Covered::SignedOut(call.reviewer.clone()));
    Ok(match drive(call, (with.runs_on)(reviewer).as_ref())? {
        // It may be a stand-in's from before, when the reviewer is back.
        Ended::Answered(answer) => {
            let role = answer.as_ref().stands_for.clone();
            let instead_of = role.map_or(Ok(None), |reviewer| {
                let first = CallId {
                    reviewer,
                    stands_for: None,
                    ..call.clone()
                };
                missed(with.dir, &first)
            })?;
            Tried::Done(Covered::Answered { answer, instead_of })
        }
        // Its account is awaited, whatever a later probe says of it.
        Ended::Out(Out::Unavailable(_)) if waits_for_login(with.dir, call)? => signed_out(),
        Ended::Failed(why) | Ended::Out(Out::Unavailable(why)) => Tried::Missed(why),
        Ended::SignedOut | Ended::Out(Out::SignedOut) => signed_out(),
        Ended::Stopped => Tried::Done(Covered::Stopped),
        Ended::NotLaunched(why) => Tried::Done(Covered::NotLaunched(why)),
        Ended::Uncertain(open) => Tried::Done(Covered::Uncertain(open)),
    })
}
