//! A model of how one step of an epic lands (#9521), in its own words: it calls
//! nothing of larch. `landing_play.rs` plays the same events on larch under
//! protocol 2, `landing_command.rs` under protocol 3, and `landing_cases.rs`
//! compares the two after each one.
//!
//! One step has one PR. Under protocol 2 its owner lands it and then hands
//! back, or, for a step that merges after others, hands back and leaves the
//! landing to the session. The PR can do all of the issue or a part, whose rest
//! is a step of its own. Under protocol 3 the owner hands the PR over before its
//! review, and larch's command has it reviewed and lands it. There a session may
//! end in each [`Phase`] of the landing, and the next one goes on.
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
//! conflict of the PR, a push of others to it, CI, a session of protocol 2 that
//! breaks off before it recorded the hand-back, a later `hold` for a PR whose lift was
//! answered, and a kill between two writes (#9522). #9407 (PRs in two projects), #9408 (the
//! operator's word on a person's step) and #9444 (a fixer that ends without a
//! word) are outside too.
use Event::{
    Agree, AnswerLift, AnswerLost, Approve, CheckWaiting, Checkpoint, Close, Conflict,
    ForgeRefuses, GrantLifts, HandBack, HoldLifts, LandAgain, LandRest, LandUnread, MergedByHand,
    OweApproval, OwnerEnds, OwnerLands, Record, RefuseLift, Resolve, Restart, SessionLands,
};

/// Who lands the step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lander {
    Owner,
    Session,
    /// larch's command, under protocol 3.
    Command,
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
    /// The operator ends the grant, and with it a lift that it gave.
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
    /// The session lands the step and ends before it has read what came of it, and
    /// a new one goes on.
    LandUnread,
    /// The session tries to land the step once more after its merge is recorded.
    LandAgain,
    Close,
    /// The step for the rest of the issue, from its start to its end.
    LandRest,
    /// The session ends and a new one goes on.
    Restart,
}

/// Every event of protocol 2 but [`LandRest`], which only ends a sequence. The
/// operator's words are here twice: few sequences come to their question.
pub const EVENTS: [Event; 26] = [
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
    LandAgain,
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
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Next {
    /// larch's command goes on with the review.
    Review,
    Land,
    Close,
    StartRest,
}

/// Where a landing under protocol 3 stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// The owner writes the change, or resolves the conflict.
    Building,
    Resolving,
    /// Its hand-back is there, and nobody has read it.
    HandedBack,
    Reviewing,
    /// It is agreed, and its landing is due.
    Landing,
    /// An approval is missing.
    Waiting,
    /// The forge merged it, and no session has read that.
    Unread,
    Merged,
    Done,
}

/// The phases that a session can end in.
pub const PHASES: [Phase; 8] = [
    Phase::Building,
    Phase::Resolving,
    Phase::HandedBack,
    Phase::Reviewing,
    Phase::Landing,
    Phase::Waiting,
    Phase::Unread,
    Phase::Merged,
];

/// What can be seen of the step from outside, in the epic and on the forge.
///
/// A head is a number here: 1 is the first agreed one, 2 the one that resolves
/// the conflict.
#[derive(Clone, Debug, Eq, PartialEq)]
#[expect(clippy::struct_excessive_bools, reason = "each is seen by itself")]
pub struct Seen {
    pub stage: Stage,
    pub issue_open: bool,
    /// How often larch wrote that it opened the issue again.
    pub reopened: usize,
    pub merged: bool,
    /// The head of each merge that larch sent and the forge made: the ordinary
    /// ones, and those past a missing approval.
    pub sent: Vec<u8>,
    pub lifted: Vec<u8>,
    /// How often larch asked the forge for a merge past a missing approval, and
    /// the head that the operator's word for the last one made was about.
    pub overrides: usize,
    pub word_for: Option<u8>,
    /// The head in the step's row.
    pub head: Option<u8>,
    /// How often the session was told of the landing, to look after it.
    pub told: usize,
    /// The step waits for an approval, and the operator has its question.
    pub waits: bool,
    pub asked: bool,
    /// Every action there is for the step and the one for the rest, in order.
    pub next: Vec<Next>,
    /// The state of the step for the rest, if there is one, and whether the
    /// first step's row names it.
    pub rest: Option<Stage>,
    pub names_rest: bool,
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
    /// Recorded by an earlier session, whose files the next one leaves alone.
    Past,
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
    /// The PR's present head, and whether it is agreed.
    head: u8,
    agreed: bool,
    conflict: bool,
    /// The target conflicts with the PR at most once.
    conflicted: bool,
    owes: bool,
    /// The head that the operator's word for a merge without the approval is
    /// about.
    lift: Option<u8>,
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
                sent: Vec::new(),
                lifted: Vec::new(),
                overrides: 0,
                word_for: None,
                head: None,
                told: 0,
                waits: false,
                asked: false,
                next: Vec::new(),
                rest: None,
                names_rest: false,
            },
            owner: Owner::AtWork(None),
            head: 1,
            agreed: false,
            conflict: false,
            conflicted: false,
            owes: false,
            lift: None,
            grant: false,
            trouble: None,
        }
    }

    pub const fn seen(&self) -> &Seen {
        &self.seen
    }

    pub fn phase(&self) -> Phase {
        match self.owner {
            Owner::AtWork(Some(Ended::Conflict)) => return Phase::Resolving,
            Owner::AtWork(_) => return Phase::Building,
            Owner::HandedBack(_) => return Phase::HandedBack,
            Owner::Recorded | Owner::Past => {}
        }
        match self.seen.stage {
            Stage::Doing | Stage::Review => Phase::Reviewing,
            Stage::Agreed if self.seen.merged => Phase::Unread,
            Stage::Agreed if self.seen.waits || self.seen.asked => Phase::Waiting,
            Stage::Agreed => Phase::Landing,
            Stage::Merged => Phase::Merged,
            Stage::Done => Phase::Done,
        }
    }

    /// Whether `event` can happen now.
    pub fn allows(&self, event: Event) -> bool {
        let open = !self.seen.merged;
        let at_work = matches!(self.owner, Owner::AtWork(_));
        let recorded = matches!(self.owner, Owner::Recorded | Owner::Past);
        let told = self.owner == Owner::AtWork(Some(Ended::Conflict));
        match event {
            Agree if self.by_command() => recorded && open && !self.agreed,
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
                Owner::AtWork(None) => self.by_command() || self.agreed && !self.owner_lands(),
                _ => false,
            },
            // Protocol 3 has a test of its own for a lost owner.
            OwnerEnds => at_work && !self.by_command(),
            Record => !at_work && self.owner != Owner::Past,
            Checkpoint | CheckWaiting => true,
            SessionLands => self.seen.next.contains(&Next::Land),
            LandUnread => self.by_command() && self.seen.next.contains(&Next::Land),
            LandAgain => recorded && self.seen.stage == Stage::Merged,
            Close => self.seen.next.contains(&Next::Close),
            LandRest => self.seen.next.contains(&Next::StartRest),
            Restart => (recorded || self.by_command()) && self.seen.stage != Stage::Done,
        }
    }

    /// `event`, which [`Self::allows`] allows, happens.
    pub fn apply(&mut self, event: Event) {
        match event {
            Agree => {
                self.agreed = true;
                if self.by_command() {
                    self.seen.stage = Stage::Agreed;
                }
            }
            Conflict => {
                self.conflict = true;
                self.conflicted = true;
            }
            Resolve => {
                self.conflict = false;
                self.head += 1;
                self.owner = Owner::AtWork(None);
                // Its reviewer checks the resolution.
                self.agreed = !self.by_command();
            }
            OweApproval => self.owes = true,
            Approve => self.owes = false,
            AnswerLift => self.lift_it(),
            GrantLifts => {
                self.grant = true;
                self.lift_it();
            }
            // The question is put again while there is still one.
            RefuseLift => self.seen.asked = self.owes_only_approval(),
            HoldLifts => {
                self.grant = false;
                self.lift = None;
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
            // A checkpoint leaves an issue closed that the step's own PR closed.
            // Landing a merged step again is refused.
            Checkpoint | LandAgain => {}
            CheckWaiting => self.settle_waits(),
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
            Restart => self.restart(),
            LandUnread => {
                self.land();
                self.restart();
            }
        }
        self.seen.next = self.next();
    }

    /// The event that takes the step on towards its end, while the world
    /// outside is kind: approvals are given and conflicts are resolved. `None`
    /// at the end.
    pub fn outstanding(&self) -> Option<Event> {
        let event = match self.owner {
            Owner::AtWork(_) if self.allows(Resolve) => Resolve,
            Owner::AtWork(_) if self.allows(HandBack) => HandBack,
            Owner::AtWork(_) if !self.agreed => Agree,
            Owner::AtWork(_) => OwnerLands,
            Owner::HandedBack(_) => Record,
            Owner::Recorded | Owner::Past => match self.seen.next.first() {
                Some(Next::Review) => Agree,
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

    fn by_command(&self) -> bool {
        self.case.lander == Lander::Command
    }

    /// The next session takes over. An owner of protocol 3 at work goes on with it.
    fn restart(&mut self) {
        self.lift = None;
        if self.owner == Owner::Recorded {
            self.owner = Owner::Past;
        }
        self.settle_waits();
    }

    fn owes_only_approval(&self) -> bool {
        !self.seen.merged && self.owes && !self.conflict
    }

    /// An approval no longer owed ends the wait, though a conflict may still
    /// stand: the landing finds that.
    fn settle_waits(&mut self) {
        if self.seen.merged || !self.owes {
            self.seen.waits = false;
            self.seen.asked = false;
        }
    }

    fn next(&self) -> Vec<Next> {
        let mut next = Vec::new();
        if !matches!(self.owner, Owner::Recorded | Owner::Past) {
            return next;
        }
        match self.seen.stage {
            Stage::Review if self.by_command() => next.push(Next::Review),
            Stage::Agreed if !self.seen.waits && !self.seen.asked => next.push(Next::Land),
            Stage::Merged => next.push(Next::Close),
            _ => {}
        }
        // The step for the rest waits only for the first part's merge.
        let merged = matches!(self.seen.stage, Stage::Merged | Stage::Done);
        if merged && self.seen.rest == Some(Stage::Doing) {
            next.push(Next::StartRest);
        }
        next
    }

    fn lift_it(&mut self) {
        self.lift = Some(self.head);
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
            // The resolved conflict leaves the change as it was, so the word
            // for the head before it still holds.
            if self.lift.is_none() {
                return Ended::OwesApproval;
            }
            self.seen.word_for = self.lift;
            self.seen.overrides += if self.trouble == Some(Trouble::Refuses) {
                2
            } else {
                1
            };
            self.seen.lifted.push(self.head);
        } else {
            self.seen.sent.push(self.head);
        }
        self.trouble = None;
        self.merge();
        Ended::Merged
    }

    /// The session takes over how a landing ended.
    fn landed(&mut self, ended: Ended) {
        self.seen.head = Some(self.head);
        self.seen.stage = if ended == Ended::Merged {
            self.seen.told += 1;
            Stage::Merged
        } else {
            Stage::Agreed
        };
        if ended == Ended::OwesApproval {
            self.seen.waits = true;
            // Asked only while the approval is all that is missing.
            self.seen.asked = self.owes_only_approval();
            if self.seen.asked && self.grant {
                self.lift_it();
            }
        }
    }

    fn record(&mut self) {
        // A hand-back that is recorded already counts once.
        let Owner::HandedBack(ended) = self.owner else {
            return;
        };
        self.owner = Owner::Recorded;
        if let Some(ended) = ended {
            self.landed(ended);
        } else {
            self.seen.stage = if self.agreed {
                Stage::Agreed
            } else {
                Stage::Review
            };
            self.seen.head = Some(self.head);
        }
        if self.case.rest && self.seen.rest.is_none() {
            self.seen.rest = Some(Stage::Doing);
            self.seen.names_rest = true;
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
    } else if seen.sent.len() + seen.lifted.len() > 1 || seen.told > 1 {
        Some("the step landed twice")
    } else if seen.overrides > 0 && seen.word_for.is_none() {
        Some("an approval was passed over without the operator's word")
    } else if case.rest && landed && !seen.names_rest {
        Some("nothing names the step for the rest")
    } else if landed && !seen.merged {
        Some("a step counts as landed without its merge")
    } else if case.rest && !seen.issue_open && seen.rest != Some(Stage::Done) {
        Some("the issue is closed, and a rest of its work is left")
    } else {
        None
    }
}
