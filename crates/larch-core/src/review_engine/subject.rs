//! What a record is about, and the names its parts go by.

use crate::implement_epic::is_token;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeSet, fmt};

/// The most rounds of a child's review and the most cycles of an epic's (contracts 11
/// and 19 of #10465). A cycle that an earlier larch searched may have as many rounds.
pub const LIMIT: u8 = 3;

/// The most cycles of an epic's final review that search the epic as a whole, each in
/// one round (#10655). A cycle after them repairs and checks only what is open.
pub const SEARCHES: u8 = 2;

/// The assignment of a reviewer that has the whole of its round's work. Names
/// leave it out.
pub const WHOLE: &str = "whole";

/// A checked word: read, written and shown as its text.
macro_rules! word {
    ($(#[$about:meta])* $name:ident, $what:literal, $holds:expr) => {
        $(#[$about])*
        #[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// # Errors
            /// Refuses a text of another form.
            pub fn new(text: &str) -> Result<Self, String> {
                let holds: fn(&str) -> bool = $holds;
                if holds(text) {
                    Ok(Self(text.to_owned()))
                } else {
                    Err(format!(concat!("`{}` is no ", $what), text))
                }
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(text: String) -> Result<Self, String> {
                Self::new(&text)
            }
        }

        impl From<$name> for String {
            fn from(word: $name) -> Self {
                word.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

/// Lowercase words joined by single hyphens, a letter first.
fn is_name(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_lowercase())
        && text.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

word!(
    /// Who proposes, sorts, negotiates or checks: a reviewer's id such as
    /// `child-generic`, or `owner` and `driver`, who take positions and are no
    /// reviewers. It names the role, never the CLI or model it runs on.
    Party,
    "id of a reviewer or negotiator",
    is_name
);
word!(
    /// One part of a round's work below a reviewer: `whole`, or an area of an
    /// epic's review.
    Assignment,
    "name of an assignment",
    is_name
);
word!(
    /// A claim in its round: `B001`.
    ClaimId,
    "claim id",
    |text| text
        .strip_prefix('B')
        .is_some_and(|digits| digits.len() >= 3
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && digits.bytes().any(|byte| byte != b'0'))
);
word!(
    /// An item of the discussion. It keeps its name over rounds and cycles.
    ItemId,
    "item id",
    is_token
);
word!(
    /// A commit's full object id.
    Commit,
    "full commit id in lower case",
    |text| matches!(text.len(), 40 | 64) && is_lower_hex(text)
);
word!(
    /// A lowercase hexadecimal SHA-256.
    Digest,
    "SHA-256",
    crate::text::is_sha256_hex
);

impl Assignment {
    #[must_use]
    pub fn whole() -> Self {
        Self(WHOLE.to_owned())
    }
}

impl Digest {
    /// The digest of `text`.
    #[must_use]
    pub fn of(text: &str) -> Self {
        Self(crate::text::hex_lower(&Sha256::digest(text)))
    }
}

/// The one review a record belongs to.
///
/// It is a child's, a cycle of an epic's, or a check after a cycle's searches.
/// A check spends no round of a search, and its claims are its own. There may
/// be any number of them, some at the same time, so each has a name.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Unit {
    Child {
        step: String,
    },
    Epic {
        cycle: u8,
    },
    /// A check of a cycle's repairs.
    Repairs {
        cycle: u8,
        check: String,
    },
    /// A check in the epic's resolution, such as that of one remedy.
    Resolution {
        check: String,
    },
    /// A check of what landed late, before the epic closes.
    Closing {
        check: String,
    },
}

/// A round of the review of one unit of `subject`.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// The reference of the epic, or of whatever else the caller has reviewed.
    pub subject: String,
    pub unit: Unit,
    pub round: u8,
}

impl Place {
    /// Whether this and `other` are rounds or checks of one review: of one
    /// child, or of one epic.
    #[must_use]
    pub fn of_one_review(&self, other: &Self) -> bool {
        let child = |place: &Self| matches!(place.unit, Unit::Child { .. });
        self.subject == other.subject && (self.unit == other.unit || !(child(self) || child(other)))
    }

    /// Whether it is a check of repairs that no search of the epic follows. It asks
    /// whether they hold, and a defect beside them has to be ultra-serious.
    #[must_use]
    pub const fn reads_only_repairs(&self) -> bool {
        matches!(self.unit, Unit::Repairs { cycle, .. } if cycle >= SEARCHES)
    }

    /// Refuse a blank subject, a step or check of no name, and a round or cycle outside
    /// 1 to [`LIMIT`].
    ///
    /// # Errors
    /// Names what is wrong.
    pub fn check(&self) -> Result<(), String> {
        let within = |what: &str, number: u8| {
            if (1..=LIMIT).contains(&number) {
                Ok(())
            } else {
                Err(format!("{what} {number} is not one of 1 to {LIMIT}"))
            }
        };
        if self.subject.is_empty() || self.subject.contains(char::is_whitespace) {
            return Err(format!("`{}` is no subject's reference", self.subject));
        }
        let named = |what: &str, name: &str| {
            if is_token(name) {
                Ok(())
            } else {
                Err(format!("`{name}` is no {what}'s name"))
            }
        };
        match &self.unit {
            Unit::Child { step } => named("step", step)?,
            Unit::Epic { cycle } => within("cycle", *cycle)?,
            Unit::Repairs { cycle, check } => {
                within("cycle", *cycle)?;
                named("check", check)?;
            }
            Unit::Resolution { check } | Unit::Closing { check } => named("check", check)?,
        }
        within("round", self.round)
    }

    /// Whether `other` is of the same unit, in this round or another.
    #[must_use]
    pub fn same_unit(&self, other: &Self) -> bool {
        (&self.subject, &self.unit) == (&other.subject, &other.unit)
    }
}

impl AsRef<Self> for Place {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.unit {
            Unit::Child { step } => write!(f, "step {step}")?,
            Unit::Epic { cycle } => write!(f, "cycle {cycle}")?,
            Unit::Repairs { cycle, check } => {
                write!(f, "check {check} of the repairs of cycle {cycle}")?;
            }
            Unit::Resolution { check } => write!(f, "check {check} in the resolution")?,
            Unit::Closing { check } => write!(f, "check {check} before the closing")?,
        }
        write!(f, " of {}, round {}", self.subject, self.round)
    }
}

/// The head read of one PR or, for an epic, of one project's target branch,
/// and the commit its change starts at.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    /// The PR's reference, or the project.
    pub of: String,
    pub base: Commit,
    pub head: Commit,
}

/// How bad a defect is (contract 8). `Critical` is the greater.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Blocking,
    Critical,
}

/// One finding as its finder raised it.
///
/// The number is the finder's within its assignment, the short name
/// `<finder>-<number>`. All of this together is the full reference. It names the
/// record by its text, and so the revisions read: another answer in its place
/// is not what is referred to.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FindingRef {
    pub place: Place,
    pub finder: Party,
    pub assignment: Assignment,
    pub number: u32,
    /// Of the record that raised it, as it is written.
    pub record: Digest,
}

/// A claim of any round: its id counts within the round alone.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRef {
    pub place: Place,
    pub claim: ClaimId,
}

/// What a reviewer of an epic has to examine.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Obligation {
    /// By its id among the obligations of the epic's [`Ledger`](super::ledger::Ledger).
    Requirement(String),
    Interface(String),
    /// What an earlier review handed on.
    Carried(ItemId),
}

impl Obligation {
    pub(super) fn check(&self) -> Result<(), String> {
        match self {
            Self::Requirement(name) => filled("coverage", "requirement", name),
            Self::Interface(name) => filled("coverage", "interface", name),
            Self::Carried(_) => Ok(()),
        }
    }
}

/// What a piece of evidence is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceKind {
    /// A test and its result.
    Test,
    /// A sentence of a contract, issue or documented promise.
    Contract,
    /// Lines of code.
    Code,
    /// What a run printed.
    Run,
}

impl EvidenceKind {
    pub(super) const ALL: [Self; 4] = [Self::Test, Self::Contract, Self::Code, Self::Run];

    /// The word an answer names it by.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Contract => "contract",
            Self::Code => "code",
            Self::Run => "run",
        }
    }
}

/// One piece of evidence: where it is, and what it shows. For a refutation
/// that is the failure it refutes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub kind: EvidenceKind,
    pub reference: String,
    pub shows: String,
}

/// Refuse blank evidence, and none at all when `needed`.
pub(crate) fn check_evidence(
    what: &str,
    evidence: &[Evidence],
    needed: bool,
) -> Result<(), String> {
    if needed && evidence.is_empty() {
        return Err(format!("{what} names no evidence"));
    }
    evidence.iter().try_for_each(|one| {
        filled(what, "evidence's reference", &one.reference)?;
        filled(what, "evidence's meaning", &one.shows)
    })
}

/// Refuse a blank `text`, the `part` of `what`.
pub(crate) fn filled(what: &str, part: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        Err(format!("{what}: the {part} is blank"))
    } else {
        Ok(())
    }
}

/// Refuse an entry of `items` that is there twice.
pub(crate) fn distinct<T: Ord>(
    what: &str,
    items: impl IntoIterator<Item = T>,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if items.into_iter().all(|item| seen.insert(item)) {
        Ok(())
    } else {
        Err(format!("{what} is named twice"))
    }
}
