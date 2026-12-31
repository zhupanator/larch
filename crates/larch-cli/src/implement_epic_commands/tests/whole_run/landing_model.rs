//! A model of how one step of an epic lands under protocol 2 (#9521), in its
//! own words: it calls nothing of larch. `landing_play.rs` plays the same
//! events on larch, and `landing_cases.rs` compares the two after each one.
//!
//! One step has one PR. Its owner lands it and then hands back, or, for a step
//! that merges after others, hands back and leaves the landing to the session.
//! The PR can do all of the issue or a part, whose rest is a step of its own.
//!
//! Who may do what, and on what evidence:
//!
//! | Who | May | On |
//! |---|---|---|
//! | owner | agree, land, resolve a conflict, hand back | its reviewers, the forge |
//! | session | move the step, keep the waiting list, land an agreed step, close it | a hand-back, a landing's result, the forge |
//! | operator | lift a missing approval, take that back | a question about this PR at its agreed head |
//! | others | approve, take an approval back, merge the PR, change the target | nothing here |
//!
//! Left out, since they have procedures and tests of their own: a merge at a
//! head that no reviewer read, a conflict before the first review, a second
//! conflict of the PR, CI, and a kill between two writes (#9522). #9407 (PRs in two projects), #9408 (the
//! operator's word on a person's step) and #9444 (a fixer that ends without a
//! word) are outside too.
use Event::{
    Agree, AnswerLift, AnswerLost, Approve, CheckWaiting, Checkpoint, Close, Conflict,
    ForgeRefuses, GrantLifts, HandBack, HoldLifts, LandRest, MergedByHand, OweApproval, OwnerEnds,
    OwnerLands, Record, RefuseLift, Resolve, Restart, SessionLands,
};

/// Who lands the step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lander {
    Owner,
    Session,
}

/// What is fixed before the first event: an owner is at work, its PR is open.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Case {
    pub lander: Lander,
    /// The PR leaves a rest of the issue undone, and closes nothing.
    pub rest: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Event {
    /// The owner's review of the PR ends agreed.
    Agree,
    /// The target changes, so that the agreed PR conflicts with it.
    Conflict,
    /// The owner merges the target in, and the result is agreed.
    Resolve,
    /// The PR turns out to need an approval, or loses the one it had.
    OweApproval,
    /// A person approves the PR.
    Approve,
    /// The operator answers the question about the approval with a lift.
    AnswerLift,
    /// The operator gives a standing grant for the project.
    GrantLifts,
    /// The operator refuses the lift.
    RefuseLift,
    /// The operator holds every lift given.
    HoldLifts,
    /// The forge refuses the next merge it is sent.
    ForgeRefuses,
    /// The forge makes the next merge it is sent, and its answer is lost.
    AnswerLost,
    /// A person merges the PR at its agreed head.
    MergedByHand,
    OwnerLands,
    /// The owner writes its hand-back, its last act.
    HandBack,
    /// The owner ends without a hand-back, and another one takes over.
    OwnerEnds,
    /// The session records the hand-back that is there, again too.
    Record,
    /// The session writes the epic and puts its child issues right.
    Checkpoint,
    /// The session asks the forge about what it waits for.
    CheckWaiting,
    SessionLands,
    Close,
    /// The step for the rest of the issue, from its start to its end.
    LandRest,
    /// The session ends and a new one goes on.
    Restart,
}

/// Every event but [`LandRest`], which only ends a sequence. The operator's
/// words are here twice: few sequences come to their question.
pub const EVENTS: [Event; 25] = [
    Agree,
    Conflict,
    Resolve,
    OweApproval,
    Approve,
    AnswerLift,
    AnswerLift,
    GrantLifts,
    GrantLifts,
    RefuseLift,
    RefuseLift,
    HoldLifts,
    HoldLifts,
    ForgeRefuses,
    AnswerLost,
    MergedByHand,
    OwnerLands,
    HandBack,
    OwnerEnds,
    Record,
    Checkpoint,
    CheckWaiting,
    SessionLands,
    Close,
    Restart,
];

/// The step's state in the epic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Doing,
    Review,
    Agreed,
    Merged,
    Done,
}

/// What the session is to do next for the issue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Next {
    Land,
    Close,
    StartRest,
}

/// What can be seen of the step from outside, in the epic and on the forge.
#[derive(Clone, Debug, Eq, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "each is seen by itself")]
pub struct Seen {
    pub stage: Stage,
    pub issue_open: bool,
    /// How often larch wrote that it opened the issue again.
    pub reopened: usize,
    pub merged: bool,
    /// The merges that larch sent and the forge made: ordinary ones, and those
    /// past a missing approval.
    pub sent: usize,
    pub lifted: usize,
    /// The step waits for an approval, and the operator has its question.
    pub waits: bool,
    pub asked: bool,
    pub next: Option<Next>,
    /// The state of the step for the rest, if there is one.
    pub rest: Option<Stage>,
}

/// How the owner's last landing ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ended {
    Merged,
    OwesApproval,
    Conflict,
}

/// The owner, up to its last act.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Owner {
    AtWork(Option<Ended>),
    /// Its hand-back says how the landing ended, `None` for one it left to the
    /// session.
    HandedBack(Option<Ended>),
    Recorded,
}

/// The operator's word for a merge without the approval, bound to the PR.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lift {
    None,
    Answered,
    ByGrant,
}

/// What the forge does with the next merge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Trouble {
    Refuses,
    AnswerLost,
}

#[derive(Clone, Debug)]
#[expect(clippy::struct_excessive_bools, reason = "each changes by itself")]
pub struct Model {
    case: Case,
    seen: Seen,
    owner: Owner,
    /// The PR's present head is agreed.
    agreed: bool,
    conflict: bool,
    /// The target conflicts with the PR at most once.
    conflicted: bool,
    owes: bool,
    lift: Lift,
    grant: bool,
    trouble: Option<Trouble>,
}

impl Model {
    pub const fn new(case: Case) -> Self {
        Self {
            case,
            seen: Seen {
                stage: Stage::Doing,
                issue_open: true,
                reopened: 0,
                merged: false,
                sent: 0,
                lifted: 0,
                waits: false,
                asked: false,
                next: None,
                rest: None,
            },
            owner: Owner::AtWork(None),
            agreed: false,
            conflict: false,
            conflicted: false,
            owes: false,
            lift: Lift::None,
            grant: false,
            trouble: None,
        }
    }

    pub const fn seen(&self) -> &Seen {
        &self.seen
    }

    /// Whether `event` can happen now.
    pub fn allows(&self, event: Event) -> bool {
        let open = !self.seen.merged;
        let at_work = matches!(self.owner, Owner::AtWork(_));
        let recorded = self.owner == Owner::Recorded;
        let told = self.owner == Owner::AtWork(Some(Ended::Conflict));
        match event {
            Agree => at_work && open && !self.agreed,
            Conflict => open && self.agreed && !self.conflicted,
            Resolve => told && open && self.conflict,
            OweApproval => open && !self.owes,
            Approve => open && self.owes,
            AnswerLift | GrantLifts | RefuseLift => self.seen.asked,
            HoldLifts => self.grant,
            ForgeRefuses | AnswerLost => open && self.trouble.is_none(),
            MergedByHand => open && self.agreed && !self.conflict && !self.owes,
            OwnerLands => at_work && self.agreed && self.owner_lands() && !told_only(self),
            HandBack => match self.owner {
                Owner::AtWork(Some(Ended::Merged | Ended::OwesApproval)) => true,
                Owner::AtWork(None) => self.agreed && !self.owner_lands(),
                _ => false,
            },
            OwnerEnds => at_work,
            Record => !at_work,
            Checkpoint | CheckWaiting => true,
            SessionLands => self.seen.next == Some(Next::Land),
            Close => self.seen.next == Some(Next::Close),
            LandRest => self.seen.next == Some(Next::StartRest) || self.rest_is_free(),
            Restart => recorded && self.seen.stage != Stage::Done,
        }
    }

    /// `event`, which [`Self::allows`] allows, happens.
    pub fn apply(&mut self, event: Event) {
        match event {
            Agree => self.agreed = true,
            Conflict => {
                self.conflict = true;
                self.conflicted = true;
            }
            Resolve => {
                self.conflict = false;
                self.owner = Owner::AtWork(None);
            }
            OweApproval => self.owes = true,
            Approve => self.owes = false,
            AnswerLift => self.lifted_by(Lift::Answered),
            GrantLifts => {
                self.grant = true;
                self.lifted_by(Lift::ByGrant);
            }
            // The question is put again.
            RefuseLift => {}
            HoldLifts => {
                self.grant = false;
                if self.lift == Lift::ByGrant {
                    self.lift = Lift::None;
                }
            }
            ForgeRefuses => self.trouble = Some(Trouble::Refuses),
            AnswerLost => self.trouble = Some(Trouble::AnswerLost),
            MergedByHand => self.merge(),
            OwnerLands => self.owner = Owner::AtWork(Some(self.land())),
            HandBack => {
                let Owner::AtWork(ended) = self.owner else {
                    return;
                };
                self.owner = Owner::HandedBack(ended);
            }
            // The next owner goes on from the review files. It lands again to
            // see how a landing ended.
            OwnerEnds => {
                if !told_only(self) {
                    self.owner = Owner::AtWork(None);
                }
            }
            Record => self.record(),
            // It changes nothing here: an issue that the step's own PR closed
            // stays closed.
            Checkpoint => {}
            CheckWaiting => {
                // An approval no longer owed ends the wait, though a conflict
                // may still stand: the landing finds that.
                if self.seen.merged || !self.owes {
                    self.seen.waits = false;
                    self.seen.asked = false;
                }
            }
            SessionLands => {
                let ended = self.land();
                self.landed(ended);
                if ended == Ended::Conflict {
                    // A new owner resolves it.
                    self.seen.stage = Stage::Review;
                    self.owner = Owner::AtWork(Some(Ended::Conflict));
                }
            }
            Close => {
                self.seen.stage = Stage::Done;
                self.close_issue();
            }
            LandRest => {
                self.seen.rest = Some(Stage::Done);
                // Its PR closes the issue.
                self.seen.issue_open = false;
            }
            // An answer lifts in the session that asked, so the next one asks
            // again. A grant is good for the whole loop.
            Restart => self.lift = Lift::None,
        }
        self.seen.next = self.next();
    }

    /// The event that takes the step on towards its end, while the world
    /// outside is kind: approvals are given and conflicts are resolved. `None`
    /// at the end.
    pub fn outstanding(&self) -> Option<Event> {
        let event = match self.owner {
            Owner::AtWork(_) if !self.agreed => Agree,
            Owner::AtWork(_) if self.allows(Resolve) => Resolve,
            Owner::AtWork(_) if self.allows(HandBack) => HandBack,
            Owner::AtWork(_) => OwnerLands,
            Owner::HandedBack(_) => Record,
            Owner::Recorded => match self.seen.next {
                Some(Next::Land) => SessionLands,
                Some(Next::Close) => Close,
                Some(Next::StartRest) => LandRest,
                None if self.seen.stage == Stage::Done => return None,
                None if self.allows(Approve) => Approve,
                None => CheckWaiting,
            },
        };
        Some(event)
    }

    fn owner_lands(&self) -> bool {
        self.case.lander == Lander::Owner
    }

    /// The step for the rest waits only for the first part's merge.
    fn rest_is_free(&self) -> bool {
        self.seen.rest == Some(Stage::Doing) && self.seen.stage == Stage::Merged
    }

    fn next(&self) -> Option<Next> {
        if self.owner != Owner::Recorded {
            return None;
        }
        match self.seen.stage {
            Stage::Agreed if !self.seen.waits && !self.seen.asked => Some(Next::Land),
            Stage::Merged => Some(Next::Close),
            Stage::Done if self.seen.rest == Some(Stage::Doing) => Some(Next::StartRest),
            _ => None,
        }
    }

    fn lifted_by(&mut self, lift: Lift) {
        self.lift = lift;
        self.seen.asked = false;
        self.seen.waits = false;
    }

    /// The forge merges the PR. Its closing words close the issue.
    fn merge(&mut self) {
        self.seen.merged = true;
        if !self.case.rest {
            self.seen.issue_open = false;
        }
    }

    /// One landing, by the owner or the session. A merge that the forge refuses
    /// is sent again, one whose answer is lost isn't.
    fn land(&mut self) -> Ended {
        if self.seen.merged {
            return Ended::Merged;
        }
        if self.conflict {
            return Ended::Conflict;
        }
        if self.owes {
            if self.lift == Lift::None {
                return Ended::OwesApproval;
            }
            self.seen.lifted += 1;
        } else {
            self.seen.sent += 1;
        }
        self.trouble = None;
        self.merge();
        Ended::Merged
    }

    /// The session takes over how a landing ended.
    fn landed(&mut self, ended: Ended) {
        self.seen.stage = if ended == Ended::Merged {
            Stage::Merged
        } else {
            Stage::Agreed
        };
        if ended == Ended::OwesApproval {
            self.seen.waits = true;
            // Asked only while the approval is all that is missing.
            self.seen.asked = !self.seen.merged && self.owes && !self.conflict;
            if self.seen.asked && self.grant {
                self.lifted_by(Lift::ByGrant);
            }
        }
    }

    fn record(&mut self) {
        // A hand-back that is recorded already counts once.
        let Owner::HandedBack(ended) = self.owner else {
            return;
        };
        self.owner = Owner::Recorded;
        match ended {
            Some(ended) => self.landed(ended),
            None => self.seen.stage = Stage::Agreed,
        }
        if self.case.rest && self.seen.rest.is_none() {
            self.seen.rest = Some(Stage::Doing);
        }
    }

    /// The issue closes once no step has work on it.
    fn close_issue(&mut self) {
        if self.seen.rest.is_none_or(|rest| rest == Stage::Done) {
            self.seen.issue_open = false;
        }
    }
}

/// The owner was told of the conflict, and resolves it before anything else.
fn told_only(model: &Model) -> bool {
    model.conflict && !model.seen.merged && model.owner == Owner::AtWork(Some(Ended::Conflict))
}

/// What is wrong with a run that is at its end, by the rules that hold for each.
pub fn wrong_at_the_end(case: Case, seen: &Seen) -> Option<&'static str> {
    let rest = case.rest.then_some(Stage::Done);
    if !seen.merged || seen.stage != Stage::Done || seen.rest != rest {
        Some("a step has not landed")
    } else if seen.issue_open {
        Some("the issue is open, and nothing of its work is left")
    } else if seen.waits || seen.asked {
        Some("something is still waited for")
    } else {
        wrong(case, seen)
    }
}

/// What is wrong with what is seen after any event.
pub fn wrong(case: Case, seen: &Seen) -> Option<&'static str> {
    let landed = matches!(seen.stage, Stage::Merged | Stage::Done);
    if seen.reopened > 0 {
        Some("the issue was opened again")
    } else if seen.sent + seen.lifted > 1 {
        Some("the step landed twice")
    } else if landed && !seen.merged {
        Some("a step counts as landed without its merge")
    } else if case.rest && !seen.issue_open && seen.rest != Some(Stage::Done) {
        Some("the issue is closed, and a rest of its work is left")
    } else {
        None
    }
}
