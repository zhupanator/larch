//! Where an epic of protocol 3 stands (#9548): its phase, review cycle and
//! round, what is outstanding, and which run on which machine answers for it.
//!
//! The session's checkpoint alone writes it, as lines of the `state` block
//! above the tables. [`Position::may_become`] lists every legal move.

use super::is_token;
use super::table::epic_digest;
use std::fmt;

/// The most cycles of an epic's review, and rounds of a cycle.
pub const LIMIT: u8 = crate::review_engine::subject::LIMIT;
pub use crate::review_engine::subject::SEARCHES;

/// A phase, in the order an epic goes through them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// The epic's own steps.
    Children,
    /// The cycle's round searches, in the first [`SEARCHES`] cycles. What the last
    /// check left is repaired beside it.
    GrandReview,
    /// The rest of the cycle's repairs, and their verification.
    Repairs,
    /// What is still serious after the last cycle.
    Resolution,
    Closing,
}

impl Phase {
    pub const ALL: [Self; 5] = [
        Self::Children,
        Self::GrandReview,
        Self::Repairs,
        Self::Resolution,
        Self::Closing,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Children => "children",
            Self::GrandReview => "grand-review",
            Self::Repairs => "repairs",
            Self::Resolution => "resolution",
            Self::Closing => "closing",
        }
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| phase.as_str() == text)
    }
}

/// A phase with its cycle and the round in it. Before the first review both
/// are 0. After it they stay those of the last round. A cycle that searches nothing
/// has round 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub phase: Phase,
    pub cycle: u8,
    pub round: u8,
}

impl Position {
    /// Where every epic begins.
    pub const START: Self = Self {
        phase: Phase::Children,
        cycle: 0,
        round: 0,
    };

    /// Whether the cycle and round can be those of the phase.
    #[must_use]
    pub const fn exists(self) -> bool {
        match self.phase {
            Phase::Children => self.cycle == 0 && self.round == 0,
            _ => 1 <= self.cycle && self.cycle <= LIMIT && 1 <= self.round && self.round <= LIMIT,
        }
    }

    /// Every position this one may move to.
    #[must_use]
    pub fn next(self) -> Vec<Self> {
        let to = |phase, cycle, round| Self {
            phase,
            cycle,
            round,
        };
        let Self { cycle, round, .. } = self;
        let mut all = match self.phase {
            Phase::Children => vec![to(Phase::GrandReview, 1, 1)],
            Phase::GrandReview => vec![
                to(Phase::GrandReview, cycle, round + 1),
                to(Phase::Repairs, cycle, round),
                // Nothing was found to repair.
                to(Phase::Resolution, cycle, round),
            ],
            Phase::Repairs => vec![
                // The records of an earlier larch can have a search in each cycle.
                to(Phase::GrandReview, cycle + 1, 1),
                to(Phase::Resolution, cycle, round),
            ],
            Phase::Resolution => vec![to(Phase::Closing, cycle, round)],
            Phase::Closing => Vec::new(),
        };
        if self.phase == Phase::Repairs && cycle >= SEARCHES {
            all.push(to(Phase::Repairs, cycle + 1, 1));
        }
        all.into_iter().filter(|next| next.exists()).collect()
    }

    /// The next legal move on the way to `goal`, one that skips a phase with nothing
    /// to do before one that doesn't. `None` there, and where no way leads.
    #[must_use]
    pub fn towards(self, goal: Self) -> Option<Self> {
        let ways = self.next().into_iter().filter(|it| it.leads_to(goal));
        ways.max_by_key(|it| (it.cycle, it.phase as u8, it.round))
    }

    fn leads_to(self, goal: Self) -> bool {
        self == goal || self.next().into_iter().any(|it| it.leads_to(goal))
    }

    /// Move to `to`.
    ///
    /// # Errors
    /// Refuses every move that [`Self::next`] does not list, naming both.
    pub fn may_become(self, to: Self) -> Result<(), String> {
        if self.exists() && self.next().contains(&to) {
            Ok(())
        } else {
            Err(format!("the epic can't go from {self} to {to}"))
        }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} cycle {} round {}",
            self.phase.as_str(),
            self.cycle,
            self.round
        )
    }
}

/// Which run answers for the epic, and the machine it is on.
///
/// The machine is a name larch made up, never the host's own: the epic may be
/// public.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Responsible {
    pub run: String,
    pub machine: String,
}

impl Responsible {
    /// Refuse a session of another run or on another machine.
    ///
    /// # Errors
    /// Names both, and what to do.
    pub fn answers(&self, own: &Self) -> Result<(), String> {
        if self.machine != own.machine {
            return Err(format!(
                "the epic's run {} is on machine {}, and this is machine {}: go on there, since no command takes an epic over on another machine yet",
                self.run, self.machine, own.machine
            ));
        }
        if self.run != own.run {
            return Err(format!(
                "the epic belongs to run {}, and this session to run {}: go on in that run",
                self.run, own.run
            ));
        }
        Ok(())
    }
}

/// What protocol 3 keeps of an epic beside its tables.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Progress {
    /// Which final review of the epic it is, from 1. The next one begins when the records
    /// of this one are lost (#10677).
    pub review: u32,
    pub position: Position,
    /// References to the work that is outstanding.
    pub outstanding: Vec<String>,
    pub responsible: Responsible,
}

/// What begins the line that names the position.
pub const PHASE: &str = "Phase: ";
const OUTSTANDING: &str = "Outstanding: ";
const RUN: &str = "Run: ";
/// Only from the second review on.
const REVIEW: &str = "Review: ";

/// `epic` as the marks of its final review `review` name it, so that none of them is taken
/// for one of a lost review.
#[must_use]
pub fn in_review(epic: &str, review: u32) -> String {
    match review {
        0 | 1 => epic.to_owned(),
        review => format!("{epic}, review {review}"),
    }
}

/// [`in_review`] read back.
#[must_use]
pub fn review_of(named: &str) -> (&str, u32) {
    let (epic, review) = named.split_once(", review ").unwrap_or((named, "1"));
    (epic, review.parse().unwrap_or(1))
}

/// What the line `mark` says before the name of `epic`, and of which of its final reviews
/// it is: [`in_review`] read back, with the epic's name or by [`epic_digest`]. `None` for a line of anything else.
#[must_use]
pub fn mark_of<'m>(mark: &'m str, epic: &str) -> Option<(&'m str, u32)> {
    let (what, named) = mark.strip_suffix(" -->")?.rsplit_once(" in ")?;
    let (own, review) = match named.split_once(", review ") {
        Some((own, review)) => (own, review.parse().ok().filter(|it| *it > 1)?),
        None => (named, 1),
    };
    (own == epic || own == epic_digest(epic)).then_some((what, review))
}

/// What the epic and a hand-back are told of `review`, whose records are lost. It has
/// nobody's words, so everyone may read it.
#[must_use]
pub fn lost(review: u32) -> String {
    format!(
        "the records of review {review} are gone: its snapshots, conversations, judgments and checks, and the texts of its private findings. Review {} begins with its first cycle. Nothing of the lost one counts as met, and its merged repairs stay",
        review.saturating_add(1)
    )
}

/// Whether `text` is what [`lost`] gives.
#[must_use]
pub fn tells_of_loss(text: &str) -> bool {
    let number = text.strip_prefix("the records of review ");
    let number = number.and_then(|it| it.split_once(' ')?.0.parse().ok());
    number.is_some_and(|it| lost(it) == text)
}

/// Whether `line` begins as one that [`Progress::render`] writes.
#[must_use]
pub fn is_progress_line(line: &str) -> bool {
    [PHASE, OUTSTANDING, RUN, REVIEW]
        .iter()
        .any(|key| line.starts_with(key))
}

/// Whether `text` is one word that a list on one line can hold.
fn is_reference(text: &str) -> bool {
    !text.is_empty()
        && text != "none"
        && !text.contains([',', '`'])
        && !text.contains(char::is_whitespace)
}

impl Progress {
    /// Its lines, which [`Self::parse`] reads once [`Self::check`]
    /// passed it.
    #[must_use]
    pub fn render(&self) -> String {
        let outstanding = if self.outstanding.is_empty() {
            "none".to_owned()
        } else {
            self.outstanding.join(", ")
        };
        let Responsible { run, machine } = &self.responsible;
        let review = match self.review {
            1 => String::new(),
            review => format!("{REVIEW}{review}\n"),
        };
        format!(
            "{PHASE}{}\n{review}{OUTSTANDING}{outstanding}\n{RUN}{run} on {machine}\n",
            self.position
        )
    }

    /// Refuse what can't be written so that it reads back.
    ///
    /// # Errors
    /// Names the part that is out of form.
    pub fn check(&self) -> Result<(), String> {
        if !self.position.exists() {
            return Err(format!("there is no {}", self.position));
        }
        if self.review == 0 {
            return Err("there is no review 0".to_owned());
        }
        if let Some(bad) = self.outstanding.iter().find(|one| !is_reference(one)) {
            return Err(format!("`{bad}` is no reference to outstanding work"));
        }
        let Responsible { run, machine } = &self.responsible;
        if is_token(run) && is_token(machine) {
            Ok(())
        } else {
            Err(format!("`{run} on {machine}` names no run on a machine"))
        }
    }

    /// Refuse to write this in the place of `written`, what the epic holds:
    /// `None` before the first checkpoint, which begins with the children.
    ///
    /// # Errors
    /// Refuses another run or machine, and a move that is not legal. Only the loss of its
    /// records begins another review, with the children, whose repairs land first.
    pub fn follows(&self, written: Option<&Self>) -> Result<(), String> {
        let before = match written {
            Some(written) => {
                written.responsible.answers(&self.responsible)?;
                let [had, now] = [written.review, self.review];
                let is_start = |at| at == Position::START;
                if now == had + 1 && is_start(self.position) && !is_start(written.position) {
                    return Ok(());
                }
                if now != had {
                    return Err(format!(
                        "the epic is in its review {had}, and can't go on at {} of review {now}",
                        self.position
                    ));
                }
                written.position
            }
            None if self.position == Position::START => return Ok(()),
            None => {
                return Err(format!(
                    "the epic begins at {}, not at {}",
                    Position::START,
                    self.position
                ));
            }
        };
        if before == self.position {
            Ok(())
        } else {
            before.may_become(self.position)
        }
    }

    /// Read them from a `state` block's content, above its first table.
    ///
    /// # Errors
    /// A line missing, there twice or of another form: a state of protocol 3
    /// always has those of the phase, the work and the run, so an unreadable one is never a new epic's.
    pub fn parse(content: &str) -> Result<Self, String> {
        let any = |key: &str| {
            let mut found = content
                .lines()
                .map(str::trim)
                .take_while(|line| !line.starts_with("```"))
                .filter_map(|line| line.strip_prefix(key));
            match (found.next(), found.next()) {
                (found, None) => Ok(found.map(str::trim)),
                (_, Some(_)) => Err(format!("the epic's state has two `{}` lines", key.trim())),
            }
        };
        let one = |key: &str| {
            any(key)?.ok_or_else(|| format!("the epic's state has no `{}` line", key.trim()))
        };
        let review = any(REVIEW)?.map_or(Ok(1), |text| {
            let read = text.parse().ok().filter(|it: &u32| *it > 1);
            read.ok_or_else(|| format!("the epic's state has the unknown review `{text}`"))
        })?;
        let phase = one(PHASE)?;
        let position = position(phase)
            .ok_or_else(|| format!("the epic's state has the unknown phase `{phase}`"))?;
        let outstanding = match one(OUTSTANDING)? {
            "none" => Vec::new(),
            list => list.split(", ").map(str::to_owned).collect(),
        };
        let run = one(RUN)?;
        let (run, machine) = run
            .split_once(" on ")
            .ok_or_else(|| format!("the epic's state names no run in `{run}`"))?;
        let progress = Self {
            review,
            position,
            outstanding,
            responsible: Responsible {
                run: run.to_owned(),
                machine: machine.to_owned(),
            },
        };
        progress.check()?;
        Ok(progress)
    }
}

/// The position that `text` displays.
fn position(text: &str) -> Option<Position> {
    let words: Vec<&str> = text.split(' ').collect();
    let [phase, "cycle", cycle, "round", round] = words[..] else {
        return None;
    };
    let position = Position {
        phase: Phase::parse(phase)?,
        cycle: cycle.parse().ok()?,
        round: round.parse().ok()?,
    };
    (position.to_string() == text).then_some(position)
}

#[cfg(test)]
#[path = "phases/tests.rs"]
pub(super) mod tests;
