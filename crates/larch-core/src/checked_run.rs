//! What `checks run` makes of one check (#10053): which commands it takes,
//! what their output proves, and the short answer an agent reads.
//!
//! Everything here is pure. The process, the logs and the record belong to the
//! command in `larch-cli`. The rule throughout: a result that isn't proven is
//! never reported as a pass, and a line no reader knows is shown, not dropped.

mod answer;
mod command;
mod demanded;
mod reading;
#[cfg(test)]
mod tests;

pub use answer::{ANSWER_BYTES, LineSource, about, one_line, page, render, several};
pub use command::{CheckCommand, CheckKind, CheckProgram, DemandedProgram};
pub use demanded::{leaves_to_ci, rule_place, startable};
pub use reading::{Block, BlockClass, HookCounts, Reader, Reading, Stream, TestCounts};

pub(crate) use answer::{NAME_CHARS, WHY_CHARS};
use serde::{Deserialize, Serialize};

/// The status of `checks run` when the check itself exited 0 and that is no
/// proof of success: output unknown, contradictory or not fully recorded, or
/// nothing ran.
pub const EXIT_UNPROVEN: u8 = 80;
/// The check could not be started.
pub const EXIT_NOT_STARTED: u8 = 81;
/// A signal ended the check.
pub const EXIT_SIGNAL: u8 = 82;
/// The check had not ended at its limit and larch stopped it, whatever status it
/// gave from then on.
pub const EXIT_TIMED_OUT: u8 = 83;
/// The check was stopped from outside.
pub const EXIT_CANCELLED: u8 = 84;
/// How the check ended can't be told.
pub const EXIT_LOST: u8 = 85;
/// A supported check that larch refuses as things stand: an equal one still
/// runs, or its place is unfit. Nothing was started.
pub const EXIT_REFUSED: u8 = 86;
/// A long check had no turn within its time to wait. Nothing was started.
pub const EXIT_NO_TURN: u8 = 87;
/// The machine had no room, and the repository leaves the check to CI.
pub const EXIT_LEFT_TO_CI: u8 = 88;
/// The words are no supported check. Nothing was started.
pub const EXIT_UNSUPPORTED: u8 = 2;
/// `checks find` knows no record of the launch.
pub const EXIT_NO_RECORD: u8 = 3;
/// `checks find` knows several records that may be the launch's.
pub const EXIT_AMBIGUOUS: u8 = 4;

/// How the check itself ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckEnd {
    Exited(i32),
    Signal,
    TimedOut,
    Cancelled,
    NotStarted(String),
    Lost(String),
}

impl CheckEnd {
    /// The failing status that the check itself gave, if any. An exit status is
    /// one byte; what isn't one is still a failure.
    #[must_use]
    pub fn failing_status(&self) -> Option<u8> {
        match self {
            Self::Exited(0)
            | Self::Signal
            | Self::TimedOut
            | Self::Cancelled
            | Self::NotStarted(_)
            | Self::Lost(_) => None,
            Self::Exited(code) => Some(u8::try_from(*code).unwrap_or(1)),
        }
    }
}

/// What larch makes of the check. Only the first three are no failure.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Passed,
    PassedWithWarnings,
    NotApplicable,
    Failed,
    /// Exit 0 from a run that did nothing: no test executed, each hook skipped.
    NothingRan,
    /// Exit 0 with output that is not the kind's known complete output.
    Unverified,
    /// Exit 0 of a check whose output larch doesn't read at all, whatever it says.
    Unread,
    /// Exit 0 with output that contradicts it, or itself.
    Contradictory,
    /// Exit 0 with a log or a redacted view that is not whole.
    Incomplete,
    NotStarted,
    /// Not started without room, since the repository leaves it to a CI check.
    LeftToCi,
    Signal,
    TimedOut,
    Cancelled,
    Lost,
}

impl Verdict {
    /// Whether the check is shown to have succeeded, or to have had nothing to
    /// check.
    #[must_use]
    pub const fn is_success(self) -> bool {
        match self {
            Self::Passed | Self::PassedWithWarnings | Self::NotApplicable => true,
            Self::Failed
            | Self::NothingRan
            | Self::Unverified
            | Self::Unread
            | Self::Contradictory
            | Self::Incomplete
            | Self::NotStarted
            | Self::LeftToCi
            | Self::Signal
            | Self::TimedOut
            | Self::Cancelled
            | Self::Lost => false,
        }
    }

    /// Whether the check itself came to an end that tells something of its subject.
    #[must_use]
    pub const fn tells(self) -> bool {
        !matches!(
            self,
            Self::NotStarted
                | Self::LeftToCi
                | Self::Signal
                | Self::TimedOut
                | Self::Cancelled
                | Self::Lost
        )
    }

    /// The words the answer starts with, after `check `.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::PassedWithWarnings => "passed with warnings",
            Self::NotApplicable => "not applicable",
            Self::Failed => "failed",
            Self::NothingRan => "ran nothing",
            Self::Unverified => "unverified",
            Self::Unread => "ended with 0, unread",
            Self::Contradictory => "contradictory",
            Self::Incomplete => "incompletely recorded",
            Self::NotStarted => "not started",
            Self::LeftToCi => "left to CI",
            Self::Signal => "ended by a signal",
            Self::TimedOut => "timed out",
            Self::Cancelled => "cancelled",
            Self::Lost => "lost",
        }
    }
}

/// What is told of [`Verdict::Unread`] wherever it is shown.
pub(crate) const UNREAD: &str = "larch didn't read its output";

/// The version of [`CheckStart`] and [`CheckRecord`].
pub const CHECK_SCHEMA_VERSION: u32 = 1;

/// What a check looks at, beside its own words (#10467).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Subject {
    /// The tree of the commit checked out, without any change beside it.
    pub tree: String,
    /// Where in the checkout the check runs, empty for its top.
    pub directory: String,
    /// The digest of the tools and settings it runs with.
    pub tools: String,
    /// The commits by which it chooses its files, for a check that does so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// What a check was started as, recorded before it starts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CheckStart {
    pub schema_version: u32,
    pub command: Vec<String>,
    pub repo_root: String,
    /// Where in the checkout the check runs.
    pub working_directory: String,
    /// The commit checked out when the check started, `-` when unread. It says
    /// nothing of uncommitted changes.
    pub head: String,
    /// Seconds since the Unix epoch.
    pub started_at: u64,
    /// The caller's own name of this launch, which no other check of the same
    /// private directory has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    /// What the check looks at, when it is a commit without any change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Subject>,
    /// Whether its owner ran it, and larch sees nothing of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

impl CheckStart {
    /// Whether `other` is the same check: every word, the checkout and the
    /// directory. The launch may be another.
    #[must_use]
    pub fn is_same_check(&self, other: &Self) -> bool {
        self.command == other.command
            && self.repo_root == other.repo_root
            && self.working_directory == other.working_directory
    }
}

/// The typed result of one check, for code. Agents read [`render`]'s text.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CheckRecord {
    #[serde(flatten)]
    pub start: CheckStart,
    pub seconds: u64,
    pub end: CheckEnd,
    pub verdict: Verdict,
    /// Why the verdict is no plain pass, empty for one.
    pub why: String,
    /// The status `checks run` exits with.
    pub exit: u8,
    /// Whether the raw log holds every byte of both streams.
    pub log_complete: bool,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
    pub tests: Option<TestCounts>,
    #[serde(default)]
    pub hooks: Option<HookCounts>,
    pub warnings: u64,
    /// Whether the start's subject was still the same when the check had ended.
    #[serde(default)]
    pub held: bool,
    /// Whether its owner may say what an output that larch doesn't know shows.
    #[serde(default)]
    pub vouchable: bool,
    /// The record of the run that this launch counts on, having run nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<String>,
    /// The CI check that judges in place of this one, for [`Verdict::LeftToCi`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_to: Option<String>,
}

/// What a check's private files tell of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckState {
    Ended(Box<CheckRecord>),
    /// It has no result, and it or something it started still runs.
    Running(CheckStart),
    /// It has no result, and nothing of it runs any more.
    Unfinished(CheckStart),
}

impl CheckState {
    #[must_use]
    pub const fn start(&self) -> &CheckStart {
        match self {
            Self::Ended(record) => &record.start,
            Self::Running(start) | Self::Unfinished(start) => start,
        }
    }
}

/// Judge one ended check. `log` and `view` say why the raw log or the redacted
/// view is not whole, if so. `stopped` tells of a check that gave a failing
/// status of its own while larch stopped it.
#[must_use]
pub fn judge(
    end: &CheckEnd,
    reading: &Reading,
    stopped: Option<&str>,
    log: Option<&str>,
    view: Option<&str>,
) -> (Verdict, String, u8) {
    let gap = || {
        log.map(|why| format!("the log is incomplete: {why}"))
            .or_else(|| view.map(|why| format!("no redacted output: {why}")))
    };
    let ended = |verdict, why: &str, exit| {
        let whys: Vec<String> = [(!why.is_empty()).then(|| why.to_owned()), gap()]
            .into_iter()
            .flatten()
            .collect();
        (verdict, whys.join("; "), exit)
    };
    match end {
        CheckEnd::Exited(0) => {}
        CheckEnd::Exited(_) => {
            return ended(
                Verdict::Failed,
                stopped.unwrap_or(""),
                end.failing_status().unwrap_or(1),
            );
        }
        CheckEnd::Signal => return ended(Verdict::Signal, "", EXIT_SIGNAL),
        CheckEnd::TimedOut => {
            return ended(Verdict::TimedOut, stopped.unwrap_or(""), EXIT_TIMED_OUT);
        }
        CheckEnd::Cancelled => return ended(Verdict::Cancelled, "", EXIT_CANCELLED),
        CheckEnd::NotStarted(why) => return ended(Verdict::NotStarted, why, EXIT_NOT_STARTED),
        CheckEnd::Lost(why) => return ended(Verdict::Lost, why, EXIT_LOST),
    }
    if let Some(why) = gap() {
        return (Verdict::Incomplete, why, EXIT_UNPROVEN);
    }
    let (verdict, why) = reading.proof();
    let exit = if verdict.is_success() {
        0
    } else {
        EXIT_UNPROVEN
    };
    (verdict, why, exit)
}
