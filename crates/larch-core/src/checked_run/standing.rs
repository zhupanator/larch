//! What a check's record counts for, and how the checks that a repository
//! demands stand for one tree (#10467).
//!
//! A record counts for the same check, on the same tree, with the same tools and
//! settings. The last run of them decides, so a later failure ends an earlier pass.

use super::{
    CheckCommand, CheckEnd, CheckRecord, CheckStart, CheckState, NAME_CHARS, Verdict, WHY_CHARS,
    one_line,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// What a check looks at, beside its own words.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Subject {
    /// The tree of the commit checked out, without any change beside it.
    pub tree: String,
    /// Where in the checkout the check runs, empty for its top.
    pub directory: String,
    /// The digest of the tools and settings it runs with.
    pub tools: String,
}

/// One check started in a step, and what became of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Launch {
    pub state: CheckState,
    /// The directory of its record.
    pub directory: String,
    /// What the owner read in an output that larch doesn't know.
    pub vouched: Option<String>,
}

impl Launch {
    /// What it is evidence of: known at its start and, once it ended, unchanged.
    fn subject(&self) -> Option<&Subject> {
        match &self.state {
            CheckState::Ended(record) if record.end_known() && !record.held => None,
            state => state.start().subject.as_ref(),
        }
    }
}

impl CheckRecord {
    /// Whether larch saw the end of the check, so that it looked at the tree again.
    const fn end_known(&self) -> bool {
        !matches!(self.end, CheckEnd::Lost(_))
    }

    /// Whether the check exited 0 and only its output is unknown to larch. The
    /// owner may say what that output shows, and nothing else.
    ///
    /// # Errors
    /// Why the owner's word can't stand for this result.
    pub fn may_be_vouched(&self) -> Result<(), String> {
        if self.verdict == Verdict::Unverified && self.end == CheckEnd::Exited(0) {
            Ok(())
        } else {
            Err(format!(
                "only an unverified check can be vouched for, and this one is {}",
                self.verdict.words()
            ))
        }
    }
}

/// The last of `launches` that ran `start`'s words on `start`'s tree with the same
/// tools, when it is shown to have passed. `launches` are in the order of their
/// starts.
#[must_use]
pub fn earlier_pass<'a>(
    start: &CheckStart,
    launches: &'a [Launch],
) -> Option<(&'a CheckRecord, &'a str)> {
    let subject = start.subject.as_ref()?;
    let last = launches.iter().rev().find(|launch| {
        launch.state.start().command == start.command && launch.subject() == Some(subject)
    })?;
    match &last.state {
        CheckState::Ended(record) if record.verdict.is_success() => {
            Some((record, record.repeats.as_deref().unwrap_or(&last.directory)))
        }
        _ => None,
    }
}

/// The checks that a repository's own instructions demand, as the owner read them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Demanded {
    /// The files whose rules were read.
    pub read: Vec<String>,
    pub checks: Vec<Demand>,
}

/// One demanded check and the place of the rule that demands it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Demand {
    pub rule: String,
    pub words: Vec<String>,
    /// Where in the checkout it runs, empty for its top.
    #[serde(default)]
    pub directory: String,
}

impl Demanded {
    /// Read the owner's file.
    ///
    /// # Errors
    /// What is missing in it. A list without the files read is no answer, since
    /// "none" would then rest on nothing.
    pub fn parse(text: &str) -> Result<Self, String> {
        let demanded: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if demanded.read.is_empty() || demanded.read.iter().any(|file| file.trim().is_empty()) {
            return Err("`read` names no file whose rules were read".to_owned());
        }
        for demand in &demanded.checks {
            if demand.rule.trim().is_empty() {
                return Err(format!("`{}` names no rule", demand.words.join(" ")));
            }
            if demand.words.is_empty() || demand.words.iter().any(String::is_empty) {
                return Err(format!("the check of `{}` has no words", demand.rule));
            }
        }
        Ok(demanded)
    }
}

/// How one demanded check stands for a tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// larch saw it pass.
    Passed,
    /// It rests on what the owner says of it.
    Vouched(String),
    /// Nothing shows that it passed, and why.
    Missing(String),
}

/// How `demand` stands for `tree` with `tools`. `launches` are in the order of
/// their starts.
#[must_use]
pub fn standing(demand: &Demand, tree: &str, tools: &str, launches: &[Launch]) -> Standing {
    let missing = |why: String| Standing::Missing(why);
    let Some((last, subject)) = launches.iter().rev().find_map(|launch| {
        let subject = launch.subject()?;
        (launch.state.start().command == demand.words
            && subject.tree == tree
            && subject.directory == demand.directory)
            .then_some((launch, subject))
    }) else {
        let unsupported = CheckCommand::parse(&demand.words).is_err();
        return missing(if unsupported {
            "larch can't run it, and nobody vouched for a run by hand on this tree".to_owned()
        } else {
            "no run of it on this tree is on record".to_owned()
        });
    };
    let place = &last.directory;
    if subject.tools != tools {
        return missing(format!("it ran with other tools or settings ({place})"));
    }
    match (&last.state, &last.vouched) {
        (CheckState::Running(_), _) => missing(format!("it still runs ({place})")),
        (CheckState::Unfinished(_), _) => missing(format!("it never ended ({place})")),
        (CheckState::Ended(record), _) if record.verdict.is_success() => Standing::Passed,
        (CheckState::Ended(record), Some(text)) if record.may_be_vouched().is_ok() => {
            Standing::Vouched(text.clone())
        }
        (CheckState::Ended(record), _) => {
            missing(format!("its last run {} ({place})", ended(record.verdict)))
        }
    }
}

const fn ended(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::NothingRan => "ran no test and no hook",
        Verdict::Unverified => "exited 0 with an output that nobody vouched for",
        Verdict::NotStarted => "could not start",
        Verdict::Lost => "was lost",
        Verdict::Failed => "failed",
        Verdict::TimedOut => "timed out",
        Verdict::Cancelled => "was cancelled",
        Verdict::Signal => "was ended by a signal",
        Verdict::Contradictory => "exited 0 with an output that contradicts it",
        Verdict::Incomplete => "is not wholly recorded",
        Verdict::Passed | Verdict::PassedWithWarnings | Verdict::NotApplicable => "passed",
    }
}

/// Every demanded check on a line of its own, and whether all passed. The status
/// is 0, [`super::EXIT_VOUCHED`] or [`super::EXIT_MISSING`].
#[must_use]
pub fn owed(demanded: &Demanded, tree: &str, tools: &str, launches: &[Launch]) -> (String, u8) {
    let mut text = format!(
        "demanded for the tree {tree}, by {}: {}\n",
        one_line(&demanded.read.join(", "), NAME_CHARS),
        match demanded.checks.len() {
            0 => "no local check".to_owned(),
            1 => "1 check".to_owned(),
            count => format!("{count} checks"),
        }
    );
    let mut exit = 0;
    for demand in &demanded.checks {
        let name = one_line(&demand.words.join(" "), NAME_CHARS);
        let rule = one_line(&demand.rule, NAME_CHARS);
        let (word, why, own) = match standing(demand, tree, tools, launches) {
            Standing::Passed => ("passed", String::new(), 0),
            Standing::Vouched(why) => ("vouched", why, super::EXIT_VOUCHED),
            Standing::Missing(why) => ("missing", why, super::EXIT_MISSING),
        };
        let why = if why.is_empty() {
            why
        } else {
            format!(": {}", one_line(&why, WHY_CHARS))
        };
        let _ = writeln!(text, "{word} {name}{why} [{rule}]");
        exit = exit.max(own);
    }
    (text, exit)
}
