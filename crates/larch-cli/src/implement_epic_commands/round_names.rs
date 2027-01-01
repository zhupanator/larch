//! What a person reads a step's rounds as (#9990): every text the verbs print
//! or log of a step names a round by [`caps::round_name`].

use super::{ImplementEpicCommand, Outcome, Run, Verb, checkpoint, checks, round_inputs};
use larch_core::implement_epic::{caps, checks::Files, grand_driver::cycle_of, timeline};
use regex::{Captures, Regex};
use std::path::{Path, PathBuf};

/// The start of the log note that names a round, before its name.
pub const NOTE: &str = "round name: ";

/// The phase and the text of a log line [`timeline::line`] made.
pub(super) fn phase_and_text(line: &str) -> Option<(&str, &str)> {
    let (_, rest) = line.strip_prefix("- ")?.split_once(' ')?;
    rest.split_once(": ")
}

/// A step's round files as the namer reads them, `None` when they cannot be read.
pub(super) struct Rounds {
    files: Option<Files>,
    migrated: bool,
}

impl Rounds {
    pub(super) fn of(run: &Run, step: &str) -> Self {
        let dir = run.dir.join("steps").join(step);
        Self {
            files: round_inputs::trusted(&dir).ok(),
            migrated: checkpoint::migrated(run, step),
        }
    }

    pub(super) fn name(&self, round: u32) -> String {
        self.files.as_ref().map_or_else(
            || caps::unknown_round(round),
            |files| caps::round_name(files, self.migrated, round),
        )
    }

    /// The name of a round whose reviewers are about to be asked.
    pub(super) fn asked(&self, round: u32) -> String {
        self.files.as_ref().map_or_else(
            || caps::unknown_round(round),
            |files| caps::asked_round_name(files, self.migrated, round),
        )
    }
}

/// `text` with each round of `step` it speaks of named by its kind.
pub(super) fn in_text(run: &Run, step: &str, text: &str) -> String {
    if !text.contains("round ") {
        return text.to_owned();
    }
    let rounds = Rounds::of(run, step);
    let mut paths = Vec::new();
    let without = paths_in(run).replace_all(text, |path: &Captures| {
        paths.push(path[0].to_owned());
        PATH
    });
    let named = caps::name_rounds(&without, |round| rounds.name(round));
    let mut paths = paths.into_iter();
    let mut parts = named.split(PATH);
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |text, part| {
        text + &paths.next().unwrap_or_default() + part
    })
}

/// What stands for a path while the rounds are named: no path and no text has it.
const PATH: &str = "\0";

/// The paths of a text that may hold `round <n>` themselves (#10670): each one that
/// [`shell_quote`](larch_core::shell_quote) quoted, and the run's own directory.
fn paths_in(run: &Run) -> Regex {
    let own = regex::escape(&run.dir.display().to_string());
    Regex::new(&format!(r#"'/[^']*'(?:"'"'[^']*')*|{own}"#)).expect("an escaped path")
}

/// `line`, one of a step's log, with the rounds of its free text named. A
/// phase or a note in a fixed form stays as its reader takes it, and so does a
/// line of the epic's own review, whose rounds are of one kind.
pub(super) fn in_log_line(run: &Run, step: &str, line: &str) -> String {
    let is_step = cycle_of(step).is_none();
    let free = phase_and_text(line).is_some_and(|(phase, text)| {
        is_step
            && matches!(phase, "note" | "escalate" | "end")
            && matches!(timeline::parse(phase, text), Ok(None))
    });
    if free {
        in_text(run, step, line)
    } else {
        line.to_owned()
    }
}

/// Note round `round`'s name in the step's log, unless the log has it: a
/// round's own line there keeps its bare number, which its readers parse.
pub(super) fn note(run: &Run, step: &str, round: u32) -> Result<(), String> {
    let text = format!("{NOTE}{}", Rounds::of(run, step).name(round));
    let path = run.step_dir(step)?.join("log.md");
    let logged = super::read_optional_file(&path)?;
    let there = logged
        .lines()
        .filter_map(phase_and_text)
        .any(|had| had == ("note", text.as_str()));
    if there {
        return Ok(());
    }
    run.log(
        step,
        &timeline::line(&larch_core::implement_epic::utc_now(), "note", &text),
    )
}

/// The step a verb is of, by its run and name.
pub(super) fn step_of(command: &ImplementEpicCommand) -> Option<(PathBuf, String)> {
    use ImplementEpicCommand as C;
    let by_dir = |dir: &Path| {
        let step = dir.file_name()?.to_str()?.to_owned();
        let run = dir.parent()?.parent()?.to_path_buf();
        Some((run, step))
    };
    let step = match command {
        C::RoundPost(args) => &args.step,
        C::RoundFetch(args) | C::RoundReview(args) | C::RoundCount(args) => &args.step,
        C::RoundAdopt(args) => &args.step,
        C::ReviewFirst(args) => &args.step,
        C::FileOlder(args) => args.step.as_ref().filter(|it| !it.starts_with('@'))?,
        C::Round(args) => args.step.as_ref()?,
        C::ReviewCli(args) => args.step.as_ref()?,
        C::ReviewPanel(args) => &args.step,
        C::SortFindings(args) => &args.step,
        C::Reviewed(args) => &args.step,
        C::Land(args) => &args.step,
        C::LandRecord(args) => &args.step,
        C::Record(args) => &args.step,
        C::AwaitFile(args) => &args.step,
        C::FixerCheck(args) => &args.step,
        C::MergeTarget(args) => &args.step,
        C::Resolution(args) => &args.step,
        C::CheckWorker(args) => match &args.dir {
            Some(dir) => return by_dir(dir),
            None => args.step.as_ref()?,
        },
        C::Settle(args) => return by_dir(&args.dir),
        C::Decide(args) => return by_dir(&args.dir),
        C::Checks(args) => return by_dir(checks::step_dir_of(args)?),
        _ => return None,
    };
    Some((super::named_run(command)?.to_path_buf(), step.clone()))
}

/// `result`, what a verb of `step` prints, with the rounds in it named. A
/// line that starts with `round` is one its caller parses, and stays.
pub(super) fn in_result(step: Option<(PathBuf, String)>, result: Verb) -> Verb {
    let Some((run, step)) = step else {
        return result;
    };
    let Ok(run) = Run::open(&run) else {
        return result;
    };
    let named = |line: String| {
        if line.starts_with("round ") {
            line
        } else {
            in_text(&run, &step, &line)
        }
    };
    match result {
        Ok(Outcome { lines, code }) => Ok(Outcome::with_code(
            lines.into_iter().map(named).collect(),
            code,
        )),
        Err(why) => Err(in_text(&run, &step, &why)),
    }
}
