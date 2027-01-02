//! Which run of a check counts, and how the checks that a repository demands
//! stand for one subject (#10467).
//!
//! A run counts for the same check on the same subject: tree, directory, tools,
//! settings and chosen files. The last run of them decides, so a later failure
//! ends an earlier pass.

use crate::checked_run::{
    CheckCommand, CheckEnd, CheckRecord, CheckStart, CheckState, NAME_CHARS, Subject, UNREAD,
    Verdict, WHY_CHARS, one_line, startable,
};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::{
    fmt::Write as _,
    path::{Component, Path},
};

/// `checks owed`: nothing is missing, and a check rests on the owner's word or on CI.
pub const EXIT_VOUCHED: u8 = 7;
/// `checks owed`: a demanded check isn't shown to have passed.
pub const EXIT_MISSING: u8 = 8;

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
    /// The subject that the run speaks for or against. A success counts only when
    /// its subject was the same at its end. A run that began on a tree and didn't
    /// succeed speaks against that tree whatever it left behind.
    fn subject(&self) -> Option<&Subject> {
        match &self.state {
            CheckState::Ended(record) if record.verdict.is_success() && !record.held => None,
            state => state.start().subject.as_ref(),
        }
    }

    /// Whether it is of the tree, directory and base of `subject`, with any tools.
    fn is_on(&self, subject: &Subject) -> bool {
        self.subject().is_some_and(|ran| {
            (&ran.tree, &ran.directory, &ran.base)
                == (&subject.tree, &subject.directory, &subject.base)
        })
    }

    fn is_left(&self) -> bool {
        matches!(&self.state, CheckState::Ended(record) if record.verdict == Verdict::LeftToCi)
    }

    /// Whether it runs, or its end says something of the subject.
    fn tells(&self) -> bool {
        match &self.state {
            CheckState::Ended(record) => record.verdict.tells(),
            CheckState::Running(_) => true,
            CheckState::Unfinished(_) => false,
        }
    }

    /// The name of the run that it speaks by: its own, or the one that a launch
    /// which ran nothing counts on. All are in one directory, which can move.
    #[must_use]
    pub fn run(&self) -> Option<&std::ffi::OsStr> {
        let repeats = match &self.state {
            CheckState::Ended(record) => record.repeats.as_deref(),
            CheckState::Running(_) | CheckState::Unfinished(_) => None,
        };
        Path::new(repeats.unwrap_or(&self.directory)).file_name()
    }
}

/// Whether the owner may say what the output of `record` shows: the check exited
/// 0, and larch neither knows its output nor saw anything bad or empty in it.
///
/// # Errors
/// Why the owner's word can't stand for this result.
pub fn may_be_vouched(record: &CheckRecord) -> Result<(), String> {
    if !matches!(record.verdict, Verdict::Unverified | Verdict::Unread)
        || record.end != CheckEnd::Exited(0)
    {
        Err(format!(
            "only an unverified or unread check can be vouched for, and this one is {}",
            record.verdict.words()
        ))
    } else if !record.vouchable {
        Err(
            "what larch does know of its output shows a failure, that nothing ran, or that a part is hidden"
                .to_owned(),
        )
    } else {
        Ok(())
    }
}

/// `subject` with the tools of the last run of `demand` on it.
///
/// An update of a tool takes nothing from a check that passed before it, and
/// a run after the update counts in its place. A check that was left to CI ran with
/// none. `launches` are in the order of their starts.
#[must_use]
pub fn as_last_run(demand: &Demand, subject: Subject, launches: &[Launch]) -> Subject {
    let is_told = was_told(&demand.words, &subject, launches);
    let last = last_of(launches, is_told, |launch| {
        launch.state.start().command == demand.words && launch.is_on(&subject)
    });
    let tools = last.and_then(|last| Some(last.subject()?.tools.clone()));
    Subject {
        tools: tools.unwrap_or(subject.tools),
        ..subject
    }
}

/// The last run of `command` on `subject`. `launches` are in the order of their
/// starts.
///
/// Beside a run that larch began, one by hand says nothing. A check that was
/// left to CI stands only where no run told anything.
#[must_use]
pub fn last_run<'a>(
    command: &[String],
    subject: &Subject,
    launches: &'a [Launch],
) -> Option<&'a Launch> {
    let own = own_run(command, Some(subject), launches).is_some();
    let of_it = |launch: &&Launch| {
        let start = launch.state.start();
        start.command == command && launch.subject() == Some(subject) && !(own && start.by_hand)
    };
    let is_told = was_told(command, subject, launches);
    last_of(launches, is_told, |launch| of_it(&launch))
}

/// The last of those `launches` that `counts` takes. When a run told anything (`is_told`),
/// no check that was left to CI is among them.
fn last_of(
    launches: &[Launch],
    is_told: bool,
    counts: impl Fn(&Launch) -> bool,
) -> Option<&Launch> {
    let last = |is_left: bool| {
        let mut newest = launches.iter().rev();
        newest.find(|launch| counts(launch) && launch.is_left() == is_left)
    };
    let left = if is_told { None } else { last(true) };
    left.or_else(|| last(false))
}

/// Whether a run of `command` told anything of the commit of `subject`, whatever its
/// tools.
fn was_told(command: &[String], subject: &Subject, launches: &[Launch]) -> bool {
    launches.iter().any(|launch| {
        launch.state.start().command == command && launch.is_on(subject) && launch.tells()
    })
}

/// Whether the check that `start` begins may still be left to CI: it is of a commit
/// without any change, and no run told anything there.
#[must_use]
pub fn may_be_left(start: &CheckStart, launches: &[Launch]) -> bool {
    (start.subject.as_ref()).is_some_and(|subject| !was_told(&start.command, subject, launches))
}

/// The directory of the last run of `command` on `subject` that larch began
/// itself, also of one that changed its checkout.
#[must_use]
pub fn own_run<'a>(
    command: &[String],
    subject: Option<&Subject>,
    launches: &'a [Launch],
) -> Option<&'a str> {
    let subject = subject?;
    launches
        .iter()
        .rev()
        .find(|launch| {
            let start = launch.state.start();
            let began = !matches!(&launch.state, CheckState::Ended(record) if matches!(record.verdict, Verdict::NotStarted | Verdict::LeftToCi));
            began
                && !start.by_hand
                && start.command == command
                && start.subject.as_ref() == Some(subject)
        })
        .map(|launch| launch.directory.as_str())
}

/// The run that `start` can count on, and the directory of its record: the last
/// one on its subject, when that is shown to have passed, or ended with 0 and
/// has an output that larch never reads.
#[must_use]
pub fn earlier_pass<'a>(
    start: &CheckStart,
    launches: &'a [Launch],
) -> Option<(&'a CheckRecord, &'a str)> {
    let last = last_run(&start.command, start.subject.as_ref()?, launches)?;
    match &last.state {
        CheckState::Ended(record)
            if record.verdict.is_success()
                || (record.verdict == Verdict::Unread && record.held) =>
        {
            Some((record, record.repeats.as_deref().unwrap_or(&last.directory)))
        }
        _ => None,
    }
}

/// The files at a repository's top that hold its instructions by convention. A
/// repository with one of them has rules to read.
pub const INSTRUCTIONS: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md"];

/// The checks that a repository's own instructions demand, as the owner read them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Demanded {
    /// The files whose rules were read. Empty when the repository has none.
    pub read: Vec<String>,
    pub checks: Vec<Demand>,
}

/// One demanded check and the place of the rule that demands it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Demand {
    pub rule: String,
    pub words: Vec<String>,
    /// Where in the checkout it runs, empty for its top. Spelled as the records of
    /// the runs have it.
    #[serde(default, deserialize_with = "below_the_top")]
    pub directory: String,
    /// The repository's word that CI may judge it when the machine has no room.
    #[serde(default)]
    pub ci: Option<LeftTo>,
}

/// The CI check that may judge in place of a local one, and the place of the line that
/// says so.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LeftTo {
    pub rule: String,
    pub check: String,
}

/// Read a directory of the checkout without the spellings that no record has, such as
/// `api/` or `./api`.
fn below_the_top<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    let written = String::deserialize(from)?;
    let mut parts = Vec::new();
    for part in Path::new(&written).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.extend(name.to_str()),
            _ => {
                return Err(D::Error::custom(format!(
                    "the directory {written} isn't spelled as a path from the top of the checkout down"
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

impl Demanded {
    /// Read the owner's file.
    ///
    /// # Errors
    /// What is missing in it. A list without the files read demands nothing, and
    /// is an answer only where [`INSTRUCTIONS`] are missing, which the caller has
    /// to see.
    pub fn parse(text: &str) -> Result<Self, String> {
        let demanded: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if (demanded.read.is_empty() && !demanded.checks.is_empty())
            || demanded.read.iter().any(|file| file.trim().is_empty())
        {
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

/// How one demanded check stands for a subject.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// larch saw it pass.
    Passed,
    /// It rests on what the owner says of it.
    Vouched(String),
    /// The CI check of this name judges it, and why it didn't run here.
    LeftToCi(String, String),
    /// Nothing shows that it passed, and why.
    Missing(String),
}

/// How `demand` stands for `subject`, or why that can't be told. `launches` are in
/// the order of their starts.
#[must_use]
pub fn standing(
    demand: &Demand,
    subject: &Result<Subject, String>,
    launches: &[Launch],
) -> Standing {
    let subject = match subject {
        Ok(subject) => subject,
        Err(why) => return Standing::Missing(why.clone()),
    };
    let Some(last) = last_run(&demand.words, subject, launches) else {
        return Standing::Missing(no_run(demand, subject, launches));
    };
    let place = &last.directory;
    let why = match &last.state {
        CheckState::Running(_) => "it still runs".to_owned(),
        CheckState::Unfinished(_) => "it never ended".to_owned(),
        CheckState::Ended(record) if record.verdict.is_success() => return Standing::Passed,
        CheckState::Ended(record) if let Some(check) = &record.left_to => {
            return Standing::LeftToCi(check.clone(), record.why.clone());
        }
        CheckState::Ended(record) => match (word_for(last, launches), may_be_vouched(record)) {
            (Some(text), Ok(())) if record.held => {
                return Standing::Vouched(if record.verdict == Verdict::Unread {
                    format!("it ended with 0, {UNREAD}, and its owner says: {text}")
                } else {
                    text.to_owned()
                });
            }
            (Some(_), Ok(())) => "the checkout or the tools changed while it ran".to_owned(),
            _ => format!("its last run {}", ended(record.verdict)),
        },
    };
    Standing::Missing(format!("{why} ({place})"))
}

/// The owner's word for the run that `launch` speaks by, whichever launch of it
/// the word was given to.
fn word_for<'a>(launch: &Launch, launches: &'a [Launch]) -> Option<&'a str> {
    let run = launch.run();
    (launches.iter().filter(|other| other.run() == run)).find_map(|other| other.vouched.as_deref())
}

/// Why no run speaks for or against `demand` on `subject`.
fn no_run(demand: &Demand, subject: &Subject, launches: &[Launch]) -> String {
    let near = launches.iter().rev().find_map(|launch| {
        let ran = launch.subject()?;
        (launch.state.start().command == demand.words
            && ran.tree == subject.tree
            && ran.directory == subject.directory)
            .then_some((ran, &launch.directory))
    });
    if let Some((ran, directory)) = near {
        let what = if ran.tools == subject.tools {
            "it ran against another base, which chose its files"
        } else {
            "it ran with other tools or settings"
        };
        format!("{what} ({directory})")
    } else if CheckCommand::parse_in(&demand.words, demand.directory.is_empty()).is_err()
        && startable(&demand.words, demand.directory.is_empty()).is_err()
    {
        "larch can't run it, and nobody vouched for a run by hand on this tree, as `checks vouch --repo-root <clone> --tmpdir <step dir> --text <seen> -- <words>` does".to_owned()
    } else {
        "no run of it on this tree is on record".to_owned()
    }
}

const fn ended(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::NothingRan => "ran no test and no hook",
        Verdict::Unverified => "exited 0 with an output that nobody vouched for",
        Verdict::Unread => "ended with 0, larch didn't read its output, and nobody vouched for it",
        Verdict::NotStarted => "could not start",
        Verdict::LeftToCi => "was left to CI",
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

/// Every demanded check on a line of its own, and whether all passed. `subjects`
/// has one for each. The status is 0, [`EXIT_VOUCHED`] or [`EXIT_MISSING`].
#[must_use]
pub fn owed(
    demanded: &Demanded,
    tree: &str,
    subjects: &[Result<Subject, String>],
    launches: &[Launch],
) -> (String, u8) {
    let mut text = format!(
        "demanded for the tree {tree}, by {}: {}\n",
        if demanded.read.is_empty() {
            "no instructions, since it has none".to_owned()
        } else {
            one_line(&demanded.read.join(", "), NAME_CHARS)
        },
        match demanded.checks.len() {
            0 => "no local check".to_owned(),
            1 => "1 check".to_owned(),
            count => format!("{count} checks"),
        }
    );
    let mut exit = 0;
    let untold = Err("what it looks at can't be told".to_owned());
    for (at, demand) in demanded.checks.iter().enumerate() {
        let name = one_line(&demand.words.join(" "), NAME_CHARS);
        let rule = one_line(&demand.rule, NAME_CHARS);
        let subject = subjects.get(at).unwrap_or(&untold);
        let (word, why, own) = match standing(demand, subject, launches) {
            Standing::Passed => ("passed", String::new(), 0),
            Standing::Vouched(why) => ("vouched", why, EXIT_VOUCHED),
            Standing::LeftToCi(_, why) => ("left to CI", why, EXIT_VOUCHED),
            Standing::Missing(why) => ("missing", why, EXIT_MISSING),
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
