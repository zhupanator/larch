//! The identity of one reviewer call.

use super::{
    panel::Right,
    record::{Record, write},
    subject::{Assignment, Digest, FindingRef, Party, Place},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

/// What a call is asked for. A reviewer may be asked for several in one round,
/// in the one conversation of its assignment.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Duty {
    Search,
    /// Decide the round's new claims.
    Sort,
    /// Name the duplicates across the parts of a split inventory.
    Join,
    /// The first exchange: positions unseen by the others.
    Position,
    /// The second exchange, over what differs.
    Discuss,
    /// Check repairs.
    Check,
    /// Confirm what the repository demands, and the owner's word for a check.
    Confirm,
}

impl Duty {
    /// What a reviewer must be allowed to do to be asked for it.
    #[must_use]
    pub const fn right(self) -> Right {
        match self {
            Self::Search => Right::Propose,
            Self::Sort | Self::Join => Right::Sort,
            Self::Position | Self::Discuss => Right::Negotiate,
            Self::Check | Self::Confirm => Right::Check,
        }
    }

    /// Whether its brief asks for the answer between markers, and not for lines
    /// alone. Whoever speaks to the reviewer of markers asks this (#10722).
    #[must_use]
    pub const fn has_markers(self) -> bool {
        match self {
            Self::Sort | Self::Join => false,
            Self::Search | Self::Position | Self::Discuss | Self::Check | Self::Confirm => true,
        }
    }
}

/// One attempt of one reviewer at one duty of one assignment.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CallId {
    pub place: Place,
    pub reviewer: Party,
    /// The reviewer whose duty a stand-in or substitute has taken over.
    pub stands_for: Option<Party>,
    pub assignment: Assignment,
    pub duty: Duty,
    /// The part of a brief too long for one call, from 1.
    pub part: u32,
    /// From 1.
    pub attempt: u32,
}

impl AsRef<Place> for CallId {
    fn as_ref(&self) -> &Place {
        &self.place
    }
}

impl CallId {
    /// Refuse a part or an attempt 0, and one that stands for itself.
    ///
    /// # Errors
    /// Names what is wrong.
    pub fn check(&self) -> Result<(), String> {
        self.place.check()?;
        if self.part == 0 || self.attempt == 0 {
            return Err("a call's part and attempt count from 1".to_owned());
        }
        if self.stands_for.as_ref() == Some(&self.reviewer) {
            return Err(format!("{} stands for itself", self.reviewer));
        }
        Ok(())
    }

    /// The full reference of the finding `number` in `record`, what this call
    /// brought.
    pub(super) fn raised<T: Record>(&self, number: u32, record: &T) -> Result<FindingRef, String> {
        Ok(FindingRef {
            place: self.place.clone(),
            finder: self.reviewer.clone(),
            assignment: self.assignment.clone(),
            number,
            record: Digest::of(&write(record)?),
        })
    }
}

/// How many `calls` there are, in all and of each reviewer.
#[must_use]
pub fn tally(calls: &[CallId]) -> String {
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for call in calls {
        *by.entry(call.reviewer.as_str()).or_default() += 1;
    }
    let by: Vec<String> = by.iter().map(|(who, it)| format!("{who} {it}")).collect();
    let noun = if calls.len() == 1 { "call" } else { "calls" };
    format!("{} {noun} ({})", calls.len(), by.join(", "))
}

impl fmt::Display for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the {:?} call of {}", self.duty, self.reviewer)?;
        if let Some(other) = &self.stands_for {
            write!(f, " for {other}")?;
        }
        write!(
            f,
            " on {}, part {}, attempt {}, {}",
            self.assignment, self.part, self.attempt, self.place
        )
    }
}

impl Record for CallId {
    const KIND: &'static str = "review-call";
    const VERSION: u32 = 1;
    type Id = Self;

    fn id(&self) -> Self {
        self.clone()
    }

    fn check(&self) -> Result<(), String> {
        Self::check(self)
    }
}
