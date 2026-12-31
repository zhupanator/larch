//! One reviewer's conversation in one review, over all its rounds (#9830).
//!
//! Every call of the reviewer goes on in it. A new session begins only where
//! the open one can't go on, as a new generation of the same conversation, so
//! that it renews no assignment, round, decision or attempt. The choice is kept
//! before a call is launched. A stop at any point then leaves on record what
//! was chosen, what may have been paid for, and what was counted.

use super::{
    call::{CallId, Duty},
    panel::Setup,
    record::Record,
    subject::{Assignment, Party, Place, Unit, distinct, filled},
};
use crate::{implement_epic::is_token, reviewer_panel::PanelUsage};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The attempts one reviewer has at one duty and part of a round.
pub const ATTEMPTS: u32 = 2;

/// The attempts of the reviewer of `call`: [`ATTEMPTS`], and one for whoever
/// stands in for a judge (contract 7).
#[must_use]
pub const fn attempts(call: &CallId) -> u32 {
    if matches!(call.duty, Duty::Sort | Duty::Join) && call.stands_for.is_some() {
        1
    } else {
        ATTEMPTS
    }
}

/// Whose conversation, and of which review. No round is in it: a review has
/// one over all its rounds, and the checks of a cycle's repairs go on in the
/// one that searched the cycle.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationId {
    /// The review, as [`review_of`] gives it.
    review: Place,
    /// The role whose work it is, whoever does it.
    pub reviewer: Party,
    pub assignment: Assignment,
}

/// The review that `place` belongs to: its first round, and for a check of a
/// cycle's repairs that of the cycle.
#[must_use]
pub fn review_of(place: &Place) -> Place {
    Place {
        subject: place.subject.clone(),
        unit: match &place.unit {
            Unit::Repairs { cycle, .. } => Unit::Epic { cycle: *cycle },
            unit @ (Unit::Child { .. }
            | Unit::Epic { .. }
            | Unit::Resolution { .. }
            | Unit::Closing { .. }) => unit.clone(),
        },
        round: 1,
    }
}

/// The role a call works for.
pub(super) fn role(call: &CallId) -> &Party {
    call.stands_for.as_ref().unwrap_or(&call.reviewer)
}

impl ConversationId {
    /// That of `role` on `assignment` in the review that `place` belongs to.
    #[must_use]
    pub fn new(place: &Place, role: &Party, assignment: &Assignment) -> Self {
        Self {
            review: review_of(place),
            reviewer: role.clone(),
            assignment: assignment.clone(),
        }
    }

    /// The conversation that `call` belongs to.
    #[must_use]
    pub fn of(call: &CallId) -> Self {
        Self::new(&call.place, role(call), &call.assignment)
    }
}

impl AsRef<Place> for ConversationId {
    fn as_ref(&self) -> &Place {
        &self.review
    }
}

impl fmt::Display for ConversationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the conversation of {} on {}, from {}",
            self.reviewer, self.assignment, self.review
        )
    }
}

/// What a session runs on. It can't be continued on anything else.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunsOn {
    pub setup: Setup,
    /// The caller's own name for the login, never an address or a key: it is
    /// posted. Only a token is taken.
    pub account: String,
}

/// The conversation's record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Conversation {
    pub id: ConversationId,
    /// The first and every new one, in order.
    pub generations: Vec<Generation>,
    pub calls: Vec<Call>,
    /// The highest running total seen of each thread that reports one.
    pub totals: Vec<ThreadTotal>,
    /// Who was out at which work, so that another took it or nobody did.
    pub missed: Vec<Missed>,
}

/// A reviewer that gave no answer to its work, and why.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Missed {
    /// The first attempt at the work, launched or not.
    pub call: CallId,
    pub why: String,
}

/// One session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    /// The role itself, or its stand-in.
    pub by: Party,
    pub runs_on: RunsOn,
    pub began: Began,
    /// The program's id of it, once a call has told it.
    pub session: Option<String>,
    /// Why it can't go on.
    pub lost: Option<String>,
}

/// Why a session was begun.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Began {
    /// The reviewer had none.
    First,
    /// The one before it is lost or can't be used.
    Lost,
    /// The one before it belongs to another account.
    OtherAccount,
    /// The one before it runs on another program, model or effort.
    OtherSetup,
    /// A stand-in took over.
    StandIn,
}

/// One call, from the choice to its end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: CallId,
    /// Its place in [`Conversation::generations`], from 0.
    pub generation: usize,
    /// The session it continues, none for one that begins the generation's.
    pub resumes: Option<String>,
    /// How often it was launched.
    pub launches: u32,
    /// Whether a launch of it found no login. Until it has an end, no stand-in
    /// takes its work.
    pub signed_out: bool,
    /// What launches of it used that were stopped, or never came to work, and
    /// so are no attempt.
    pub before: Vec<Charge>,
    pub state: State,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum State {
    /// Chosen, and to be launched.
    Planned,
    /// Its launch began. Until its end is known it may have run.
    Started,
    Ended {
        end: End,
        charge: Charge,
    },
}

/// How a call ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum End {
    /// Its answer was taken.
    Answered,
    /// It gave no answer.
    Failed { why: String },
    /// It answered in a form that can't be read. The next attempt is told why.
    Refused { why: String },
    /// Its session is gone or can't be used.
    SessionLost { why: String },
    /// Another attempt began first. An answer of it is never taken.
    Superseded,
}

/// What a call used.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Charge {
    Known(PanelUsage),
    /// Of a call whose report is cut: it used this, and perhaps more.
    AtLeast(PanelUsage),
    /// The next whole total of its thread holds it, if one comes.
    Unknown,
}

/// The highest running total seen of one thread, field by field.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadTotal {
    pub thread: String,
    pub total: PanelUsage,
}

/// What a call's output says it used.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Spent {
    /// The call's own tokens, as the program reports them.
    pub usage: PanelUsage,
    /// Whether they are all of them.
    pub whole: bool,
    /// The thread they count against, for a program that reports running
    /// totals.
    pub thread: Option<String>,
    /// A resumed thread's running total.
    pub total: Option<PanelUsage>,
}

/// One launch of a call. A call whose launch was no attempt has several.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Launched {
    pub call: CallId,
    /// Which one, from 1.
    pub launch: u32,
}

impl AsRef<Place> for Launched {
    fn as_ref(&self) -> &Place {
        self.call.as_ref()
    }
}

impl fmt::Display for Launched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "launch {} of {}", self.launch, self.call)
    }
}

/// What one launched call brought, as it is kept before anything is made of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub of: Launched,
    pub ran: Ran,
    /// Its text, whatever became of the call.
    pub answer: String,
    pub session: Option<String>,
    pub spent: Spent,
}

/// How the program ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ran {
    Answered,
    SessionLost {
        why: String,
    },
    Failed {
        why: String,
    },
    /// Someone stopped it.
    Stopped,
    /// The program is not signed in to its account.
    SignedOut,
    /// It was refused before anything ran.
    NotLaunched {
        why: String,
    },
}

impl Record for Reply {
    const KIND: &'static str = "review-reply";
    const VERSION: u32 = 1;
    type Id = Launched;

    fn id(&self) -> Launched {
        self.of.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.of.call.check()
    }
}

/// What is to be done about a call that was asked for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// Launch it. The conversation is to be saved before.
    Launch(Launch),
    /// This launch at the same work may have run, whoever's it is: first its
    /// end has to be settled.
    Uncertain(Launched),
    /// The work has its answer, by this launch.
    Answered(Launched),
    /// It has ended without an answer.
    Ended(End),
}

/// How a call is launched.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Launch {
    pub runs_on: RunsOn,
    /// The session to continue. None starts one, with the complete material.
    pub resume: Option<String>,
    /// Why the call's session was begun.
    pub began: Began,
    /// The role's answers that the session doesn't know: a stand-in's, while
    /// the reviewer was out, or the reviewer's own before the session began.
    /// A judge is told of none: it knows no earlier decision.
    pub unseen: Vec<Launched>,
}

impl Conversation {
    /// The conversation of `call`, with nothing in it.
    #[must_use]
    pub fn new(call: &CallId) -> Self {
        Self {
            id: ConversationId::of(call),
            generations: Vec::new(),
            calls: Vec::new(),
            totals: Vec::new(),
            missed: Vec::new(),
        }
    }

    /// What the record says of the work of `id`, `None` when a launch is due.
    #[must_use]
    pub fn known(&self, id: &CallId) -> Option<Next> {
        let work = || self.calls.iter().filter(|call| same_work(&call.id, id));
        if let Some(call) = work().find(|call| call.answered()) {
            return Some(Next::Answered(call.launched()));
        }
        if let Some(call) = work().find(|call| call.state == State::Started) {
            return Some(Next::Uncertain(call.launched()));
        }
        let own = work().find(|call| call.id == *id)?;
        match &own.state {
            State::Ended { end, .. } => Some(Next::Ended(end.clone())),
            State::Planned | State::Started => None,
        }
    }

    /// Choose how `id` is called on `on`, or give the choice made before,
    /// whatever `on` is now.
    ///
    /// It ends no call. One that may have run is named, and the caller settles
    /// it by [`Self::end`], as superseded where nothing tells how it ended.
    ///
    /// # Errors
    /// A call of another conversation, an attempt that is not the next or is
    /// past [`ATTEMPTS`], one beside a planned call of the same
    /// reviewer, and any while another reviewer's at the same work waits for its
    /// login.
    pub fn plan(&mut self, id: &CallId, on: &RunsOn) -> Result<Next, String> {
        id.check()?;
        if ConversationId::of(id) != self.id {
            return Err(format!("{id} is no call of {}", self.id));
        }
        if let Some(known) = self.known(id) {
            return Ok(known);
        }
        let work = || self.calls.iter().filter(|call| same_work(&call.id, id));
        let own: Vec<&Call> = work()
            .filter(|call| call.id.reviewer == id.reviewer)
            .collect();
        // A missing login holds against a stand-in, also for a call that was
        // planned before it. The reviewer itself waits for no stand-in's.
        let barred = work()
            .find(|call| {
                call.state == State::Planned
                    && call.signed_out
                    && call.id.reviewer != id.reviewer
                    && id.stands_for.is_some()
            })
            .map(|call| {
                format!(
                    "{} is still to be launched once its account is signed in",
                    call.id
                )
            });
        if own.iter().any(|call| call.id == *id) {
            return barred.map_or_else(|| self.again_planned(id, on), Err);
        }
        let attempts = attempts(id);
        if id.attempt > attempts {
            return Err(format!("{id} is past the {attempts} attempts"));
        }
        let made = own.len();
        if usize::try_from(id.attempt) != Ok(made + 1) {
            return Err(format!("{id} is not the next attempt: {made} were made"));
        }
        if let Some(why) = barred {
            return Err(why);
        }
        if let Some(call) = own.iter().find(|call| call.state == State::Planned) {
            return Err(format!("{} is still to be launched", call.id));
        }
        let generation = self.generation(id, on);
        let call = Call {
            id: id.clone(),
            generation,
            resumes: self.generations[generation].session.clone(),
            launches: 0,
            signed_out: false,
            before: Vec::new(),
            state: State::Planned,
        };
        let launch = self.launch(&call);
        self.calls.push(call);
        Ok(Next::Launch(launch))
    }

    /// The choice made before for `id`, or a new one when its session is lost.
    fn again_planned(&mut self, id: &CallId, on: &RunsOn) -> Result<Next, String> {
        let generation = self.call(id)?.generation;
        if self.generations[generation].lost.is_some() {
            let generation = self.generation(id, on);
            let session = self.generations[generation].session.clone();
            let call = self.call(id)?;
            (call.generation, call.resumes) = (generation, session);
        }
        let call = self.call(id)?.clone();
        Ok(Next::Launch(self.launch(&call)))
    }

    fn launch(&self, call: &Call) -> Launch {
        let generation = &self.generations[call.generation];
        Launch {
            runs_on: generation.runs_on.clone(),
            resume: call.resumes.clone(),
            began: generation.began,
            unseen: self.unseen(call),
        }
    }

    fn unseen(&self, call: &Call) -> Vec<Launched> {
        if matches!(call.id.duty, Duty::Sort | Duty::Join) {
            return Vec::new();
        }
        let own = |it: &Call| it.answered() && it.generation == call.generation;
        let known = (call.resumes.as_ref())
            .and_then(|_| self.calls.iter().rposition(own))
            .map_or(0, |last| last + 1);
        (self.calls[known..].iter())
            .filter(|it| it.answered())
            .map(Call::launched)
            .collect()
    }

    /// The generation `id` goes on in: the caller's last one that runs on `on`
    /// and can go on, else a new one.
    fn generation(&mut self, id: &CallId, on: &RunsOn) -> usize {
        let own = |it: &&Generation| it.by == id.reviewer;
        let open = |it: &Generation| own(&it) && it.runs_on == *on && it.lost.is_none();
        if let Some(at) = self.generations.iter().rposition(open) {
            return at;
        }
        let began = match self.generations.iter().rev().find(own) {
            None if id.stands_for.is_some() => Began::StandIn,
            None => Began::First,
            Some(last) if last.lost.is_some() => Began::Lost,
            Some(last) if last.runs_on.account != on.account => Began::OtherAccount,
            Some(_) => Began::OtherSetup,
        };
        self.generations.push(Generation {
            by: id.reviewer.clone(),
            runs_on: on.clone(),
            began,
            session: None,
            lost: None,
        });
        self.generations.len() - 1
    }

    /// Record that a launch of `id` begins, to be saved before it does, and say
    /// which.
    ///
    /// # Errors
    /// Refuses a call that is not planned.
    pub fn start(&mut self, id: &CallId) -> Result<Launched, String> {
        let call = self.call(id)?;
        if call.state != State::Planned {
            return Err(format!("{id} was launched before"));
        }
        call.launches += 1;
        call.state = State::Started;
        Ok(call.launched())
    }

    /// Record that a launch of `id` was no attempt, whether for want of a login,
    /// and what it `spent`: the call is to be launched again, as it was chosen.
    ///
    /// # Errors
    /// Refuses a call whose launch did not begin.
    pub fn again(&mut self, id: &CallId, signed_out: bool, spent: &Spent) -> Result<(), String> {
        if self.call(id)?.state != State::Started {
            return Err(format!("{id} was not launched"));
        }
        let charge = self.charge(spent);
        let call = self.call(id)?;
        if charge != Charge::Known(PanelUsage::default()) {
            call.before.push(charge);
        }
        call.signed_out |= signed_out;
        call.state = State::Planned;
        Ok(())
    }

    fn call(&mut self, id: &CallId) -> Result<&mut Call, String> {
        (self.calls.iter_mut().find(|call| call.id == *id))
            .ok_or_else(|| format!("{id} was never planned"))
    }

    /// Record how `id` ended, the `session` it ran in and what it `spent`,
    /// None where nothing says. An end on record stays: the same call is
    /// counted once, and one that was superseded can only have its charge told.
    ///
    /// # Errors
    /// Refuses a call that was never launched.
    pub fn end(
        &mut self,
        id: &CallId,
        end: End,
        session: Option<&str>,
        spent: Option<&Spent>,
    ) -> Result<(), String> {
        let call = self.call(id)?;
        let generation = call.generation;
        let end = match &call.state {
            State::Planned => return Err(format!("{id} was never launched")),
            State::Started => end,
            State::Ended {
                end: kept @ End::Superseded,
                charge: Charge::Unknown,
            } => kept.clone(),
            State::Ended { .. } => return Ok(()),
        };
        let charge = spent.map_or(Charge::Unknown, |spent| self.charge(spent));
        let generation = &mut self.generations[generation];
        if generation.session.is_none() && end != End::Superseded {
            generation.session = session.map(str::to_owned);
        }
        if let End::SessionLost { why } = &end {
            generation.lost = Some(why.clone());
        }
        self.call(id)?.state = State::Ended { end, charge };
        Ok(())
    }

    /// Count a call's own tokens and keep its thread's total (#9783). A report
    /// that is cut, or a total below the thread's own, is no baseline: the
    /// thread's next whole total then counts those tokens once (#9794).
    fn charge(&mut self, spent: &Spent) -> Charge {
        let Some(thread) = &spent.thread else {
            return if spent.whole {
                Charge::Known(spent.usage)
            } else if spent.usage.is_zero() {
                Charge::Unknown
            } else {
                Charge::AtLeast(spent.usage)
            };
        };
        let at = (self.totals.iter()).position(|kept| kept.thread == *thread);
        let baseline = at.map_or_else(PanelUsage::default, |at| self.totals[at].total);
        if !spent.whole || spent.total.is_some_and(|total| total.fell_below(&baseline)) {
            return Charge::Unknown;
        }
        let usage = (spent.total).map_or(spent.usage, |total| total.less_baseline(&baseline));
        let total = spent.total.unwrap_or(spent.usage);
        if !total.is_zero() {
            let total = total.highest(&baseline);
            match at {
                Some(at) => self.totals[at].total = total,
                None => self.totals.push(ThreadTotal {
                    thread: thread.clone(),
                    total,
                }),
            }
        }
        Charge::Known(usage)
    }

    /// Record that the reviewer of `call` is out at that work, and `why`. Of
    /// several reasons the last one stands.
    ///
    /// # Errors
    /// Refuses a call of another conversation.
    pub fn miss(&mut self, call: &CallId, why: &str) -> Result<(), String> {
        if ConversationId::of(call) != self.id {
            return Err(format!("{call} is no call of {}", self.id));
        }
        self.missed.retain(|it| it.call != *call);
        self.missed.push(Missed {
            call: call.clone(),
            why: why.to_owned(),
        });
        Ok(())
    }

    /// What all its launches used, and how many of them have used more, or an
    /// unknown amount.
    #[must_use]
    pub fn used(&self) -> (PanelUsage, usize) {
        let mut used = PanelUsage::default();
        let mut open = 0;
        for call in &self.calls {
            let last = match &call.state {
                State::Planned => None,
                State::Started => Some(Charge::Unknown),
                State::Ended { charge, .. } => Some(*charge),
            };
            for charge in call.before.iter().copied().chain(last) {
                match charge {
                    Charge::Known(usage) => used.add(usage),
                    Charge::AtLeast(usage) => {
                        used.add(usage);
                        open += 1;
                    }
                    Charge::Unknown => open += 1,
                }
            }
        }
        (used, open)
    }

    /// Why the answer of the attempt before `id` could not be read, if that is
    /// what ended it.
    #[must_use]
    pub fn refused_before(&self, id: &CallId) -> Option<&str> {
        let before = (self.calls.iter())
            .rfind(|call| same_work(&call.id, id) && call.id.attempt + 1 == id.attempt)?;
        match &before.state {
            State::Ended {
                end: End::Refused { why },
                ..
            } => Some(why),
            _ => None,
        }
    }

    /// The attempts at the work of `id` on record, and those that never came to a
    /// launch because the reviewer was out.
    #[must_use]
    pub fn attempted(&self, id: &CallId) -> Vec<CallId> {
        let launched = self.calls.iter().filter(|call| call.launches > 0);
        let mut all: Vec<CallId> = launched.map(|call| call.id.clone()).collect();
        for missed in &self.missed {
            if !all.contains(&missed.call) {
                all.push(missed.call.clone());
            }
        }
        all.retain(|call| same_work(call, id));
        all
    }

    /// Whether the role has an answer to the work of `id`, by whomever.
    #[must_use]
    pub fn is_answered(&self, id: &CallId) -> bool {
        self.answered_by(id).is_some()
    }

    /// The call that answered the work of `id`, by whomever.
    #[must_use]
    pub fn answered_by(&self, id: &CallId) -> Option<&CallId> {
        (self.calls.iter())
            .find(|call| same_work(&call.id, id) && call.answered())
            .map(|call| &call.id)
    }

    /// Take the answer of the attempt `id` itself.
    ///
    /// # Errors
    /// Another attempt replaced it, or no answer of it is on record.
    pub fn takes(&self, id: &CallId) -> Result<(), String> {
        if (self.calls.iter()).any(|call| call.id == *id && call.answered()) {
            Ok(())
        } else if self.is_superseded(id) {
            Err(format!("{id} was replaced before it answered"))
        } else {
            Err(format!("{} has no answer of {id}", self.id))
        }
    }

    /// It as others may read it: why a call failed or was refused, a session was
    /// lost or a reviewer was out can quote what the program printed, which stays
    /// on its machine.
    #[must_use]
    pub fn without_output(&self) -> Self {
        const LOCAL: &str = "the reason stayed on the machine that it ran on";
        let mut shown = self.clone();
        for call in &mut shown.calls {
            if let State::Ended {
                end: End::Failed { why } | End::Refused { why } | End::SessionLost { why },
                ..
            } = &mut call.state
            {
                LOCAL.clone_into(why);
            }
        }
        for lost in shown
            .generations
            .iter_mut()
            .filter_map(|it| it.lost.as_mut())
        {
            LOCAL.clone_into(lost);
        }
        for one in &mut shown.missed {
            LOCAL.clone_into(&mut one.why);
        }
        shown
    }

    /// Count every answered call whose answer `is_here` denies as superseded,
    /// its charge kept: it was lost with the machine it was given on. Its work
    /// is due again, and should that answer come later, it is refused.
    pub fn lose_answers(&mut self, is_here: impl Fn(&CallId) -> bool) {
        for call in &mut self.calls {
            if let State::Ended {
                end: end @ End::Answered,
                ..
            } = &mut call.state
                && !is_here(&call.id)
            {
                *end = End::Superseded;
            }
        }
    }

    /// Go on in no session of `by` that `holds` denies: it isn't shown to be the
    /// account's here. A call that was planned in one goes on in a new one.
    ///
    /// # Errors
    /// What `holds` fails with.
    pub fn disown(
        &mut self,
        by: &Party,
        holds: impl Fn(&str) -> Result<bool, String>,
    ) -> Result<(), String> {
        for one in self.generations.iter_mut().filter(|one| one.by == *by) {
            if let Some(session) = &one.session
                && one.lost.is_none()
                && !holds(session)?
            {
                one.lost = Some("it isn't shown to be this account's".to_owned());
            }
        }
        Ok(())
    }

    /// Whether `earlier` is a state that this conversation has been in, so that
    /// nothing of it is missing here.
    #[must_use]
    pub fn goes_on_from(&self, earlier: &Self) -> bool {
        let session = |now: &Generation, then: &Generation| {
            (&now.by, &now.runs_on, now.began) == (&then.by, &then.runs_on, then.began)
                && (then.session.is_none() || now.session == then.session)
                && (then.lost.is_none() || now.lost.is_some())
        };
        let call = |now: &Call, then: &Call| {
            // Only a call still to be launched may move to another session.
            let same = (now.generation, &now.resumes) == (then.generation, &then.resumes);
            now.id == then.id
                && (same || then.state == State::Planned)
                && now.launches >= then.launches
                && now.before.starts_with(&then.before)
                && now.signed_out >= then.signed_out
                // What has ended is launched no more.
                && (!matches!(then.state, State::Ended { .. })
                    || (now.launches, &now.before) == (then.launches, &then.before))
                && now.state.goes_on_from(&then.state, now.launches > then.launches)
        };
        let totals = |then: &ThreadTotal| {
            (self.totals.iter())
                .any(|now| now.thread == then.thread && now.total.highest(&then.total) == now.total)
        };
        self.id == earlier.id
            && self.generations.len() >= earlier.generations.len()
            && (self.generations.iter().zip(&earlier.generations))
                .all(|(now, then)| session(now, then))
            && self.calls.len() >= earlier.calls.len()
            && (self.calls.iter().zip(&earlier.calls)).all(|(now, then)| call(now, then))
            && earlier.totals.iter().all(totals)
            && (earlier.missed.iter())
                .all(|then| self.missed.iter().any(|now| now.call == then.call))
    }

    /// Whether another attempt began before the end of `id` was known, so that
    /// an answer of it is never taken.
    #[must_use]
    pub fn is_superseded(&self, id: &CallId) -> bool {
        let superseded = |state: &State| {
            matches!(
                state,
                State::Ended {
                    end: End::Superseded,
                    ..
                }
            )
        };
        (self.calls.iter()).any(|call| call.id == *id && superseded(&call.state))
    }
}

impl State {
    /// Whether a call can come to it from `earlier`, `again` where it was
    /// launched since. An end stays, but an answer can be lost, and a charge
    /// can come late.
    fn goes_on_from(&self, earlier: &Self, again: bool) -> bool {
        match (earlier, self) {
            (Self::Planned, Self::Planned) | (Self::Started, _) => true,
            (Self::Planned, _) => again,
            (
                Self::Ended { end, charge },
                Self::Ended {
                    end: now,
                    charge: known,
                },
            ) => {
                (now == end || (end, now) == (&End::Answered, &End::Superseded))
                    && (known == charge || *charge == Charge::Unknown)
            }
            (Self::Ended { .. }, _) => false,
        }
    }
}

impl Call {
    /// Its last launch.
    #[must_use]
    pub fn launched(&self) -> Launched {
        Launched {
            call: self.id.clone(),
            launch: self.launches,
        }
    }

    /// Whether its answer was taken.
    #[must_use]
    pub const fn answered(&self) -> bool {
        matches!(
            self.state,
            State::Ended {
                end: End::Answered,
                ..
            }
        )
    }
}

/// Whether two calls of one conversation are at the same duty and part of the
/// same round.
fn same_work(one: &CallId, other: &CallId) -> bool {
    let work = |call: &CallId| -> (Place, Duty, u32) { (call.place.clone(), call.duty, call.part) };
    work(one) == work(other)
}

impl Record for Conversation {
    const KIND: &'static str = "review-conversation";
    const VERSION: u32 = 1;
    type Id = ConversationId;

    fn id(&self) -> ConversationId {
        self.id.clone()
    }

    fn check(&self) -> Result<(), String> {
        if review_of(&self.id.review) != self.id.review {
            return Err("it is named by a round or a check, not by its review".to_owned());
        }
        for one in &self.generations {
            let what = format!("a session of {}", one.by);
            filled(&what, "model", &one.runs_on.setup.model)?;
            if !is_token(&one.runs_on.account) {
                return Err(format!("{what}: its account is no plain name"));
            }
            if let Some(session) = &one.session {
                filled(&what, "id", session)?;
            }
        }
        distinct("a call", self.calls.iter().map(|call| &call.id))?;
        for call in &self.calls {
            call.id.check()?;
            if ConversationId::of(&call.id) != self.id {
                return Err(format!("{} is no call of it", call.id));
            }
            let Some(generation) = self.generations.get(call.generation) else {
                return Err(format!("{} is of no session", call.id));
            };
            if generation.by != call.id.reviewer {
                return Err(format!(
                    "{} is in the session of {}",
                    call.id, generation.by
                ));
            }
            if call.launches == 0 && call.state != State::Planned {
                return Err(format!("{} ran and was never launched", call.id));
            }
            if call.resumes.is_some() && call.resumes != generation.session {
                return Err(format!("{} continues another session", call.id));
            }
        }
        distinct(
            "work that was missed",
            self.missed.iter().map(|it| &it.call),
        )?;
        for one in &self.missed {
            one.call.check()?;
            filled(&one.call.to_string(), "reason", &one.why)?;
            if ConversationId::of(&one.call) != self.id {
                return Err(format!("{} is no call of it", one.call));
            }
        }
        distinct("a thread's total", self.totals.iter().map(|it| &it.thread))
    }
}
