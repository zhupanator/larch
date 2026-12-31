//! The answer an agent reads: one line for proven success, else both outcomes,
//! the log and as much of the redacted output as the limit holds.

use super::{
    Block, BlockClass, CheckEnd, CheckRecord, CheckStart, CheckState, Reading, UNREAD, Verdict,
};
use crate::timestamp::utc_seconds_z;
use jiff::Timestamp;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

/// Most bytes of an answer, so at most as many characters. It stays under what
/// the host cuts, and under what `implement-epic wait` shows of a check.
pub const ANSWER_BYTES: usize = 7_900;
/// Bytes kept free for the heading of a group of lines, twice, since adding
/// lines can split a group.
const GROUP_BYTES: usize = 128;
pub const NAME_CHARS: usize = 300;
pub const WHY_CHARS: usize = 600;
/// What ends a line of which only the start is shown.
const CUT: &str = " [… the rest of this line isn't shown]";

/// The redacted view of a check's output: stdout's lines, then stderr's.
pub trait LineSource {
    /// Lines `first` to `last`, counted from 1, without their line ends.
    ///
    /// # Errors
    /// The view can't be read.
    fn lines(&self, first: u64, last: u64) -> io::Result<Vec<String>>;
    fn stdout_lines(&self) -> u64;
    fn total_lines(&self) -> u64;
    fn total_bytes(&self) -> u64;
}

/// `text` on one line, cut to `most` characters.
#[must_use]
pub fn one_line(text: &str, most: usize) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if line.chars().count() <= most {
        return line;
    }
    line.chars().take(most).chain(" […]".chars()).collect()
}

/// The lines of the view an answer shows.
struct Shown<'a> {
    view: &'a dyn LineSource,
    lines: BTreeMap<u64, String>,
    /// The lines of which only the start is shown. They count as not shown.
    cut: BTreeSet<u64>,
    room: usize,
}

impl Shown<'_> {
    /// Show whole lines of `first` to `last`, from the start or from the end,
    /// in at most `most` bytes.
    fn take(&mut self, first: u64, last: u64, most: usize, from_end: bool) -> io::Result<()> {
        let most = most.min(self.room).saturating_sub(GROUP_BYTES);
        // Every line takes a byte or more, so no more lines than this can fit.
        let reach = most as u64;
        let (first, last) = if from_end {
            (first.max(last.saturating_sub(reach)), last)
        } else {
            (first, last.min(first.saturating_add(reach)))
        };
        if most == 0 || first > last {
            return Ok(());
        }
        let mut lines: Vec<(u64, String)> =
            (first..=last).zip(self.view.lines(first, last)?).collect();
        if from_end {
            lines.reverse();
        }
        let mut used = 0;
        for (number, line) in lines {
            if self.lines.contains_key(&number) && !self.cut.contains(&number) {
                continue;
            }
            if used + line.len() + 1 > most {
                break;
            }
            used += line.len() + 1;
            self.cut.remove(&number);
            self.lines.insert(number, line);
        }
        if used > 0 {
            self.room = self.room.saturating_sub(used + GROUP_BYTES);
        }
        Ok(())
    }

    /// Show the start of `block` in at most `most` bytes: whole lines, or a
    /// marked excerpt of its first line when that line alone is too wide.
    fn take_start(&mut self, block: &Block, most: usize) -> io::Result<()> {
        self.take(block.first, block.last, most, false)?;
        if self.lines.range(block.first..=block.last).next().is_some() {
            return Ok(());
        }
        let most = most
            .min(self.room)
            .saturating_sub(GROUP_BYTES + CUT.len() + 1);
        let Some(line) = self.view.lines(block.first, block.first)?.pop() else {
            return Ok(());
        };
        let part = &line[..line.floor_char_boundary(most)];
        if !part.is_empty() {
            let line = format!("{part}{CUT}");
            self.room = self.room.saturating_sub(line.len() + 1 + GROUP_BYTES);
            self.cut.insert(block.first);
            self.lines.insert(block.first, line);
        }
        Ok(())
    }

    /// How many lines are shown whole.
    fn whole_lines(&self) -> u64 {
        (self.lines.len() - self.cut.len()) as u64
    }

    fn holds(&self, block: &Block) -> bool {
        let lines = block.first..=block.last;
        self.lines.range(lines.clone()).count() as u64 == block.last - block.first + 1
            && self.cut.range(lines).next().is_none()
    }

    fn text(&self) -> String {
        let border = self.view.stdout_lines();
        let mut text = String::new();
        let mut group: Vec<&str> = Vec::new();
        let mut first = 0;
        let mut lines = self.lines.iter().peekable();
        while let Some((number, line)) = lines.next() {
            if group.is_empty() {
                first = *number;
            }
            group.push(line);
            let goes_on = lines
                .peek()
                .is_some_and(|(next, _)| **next == number + 1 && *number != border);
            if !goes_on {
                let stream = if *number <= border {
                    "stdout"
                } else {
                    "stderr"
                };
                let _ = writeln!(text, "--- {stream}, lines {first}-{number}");
                for line in std::mem::take(&mut group) {
                    text.push_str(line);
                    text.push('\n');
                }
            }
        }
        text
    }
}

/// Choose the lines of a view too long to show whole.
fn excerpt(shown: &mut Shown<'_>, reading: &Reading) -> io::Result<()> {
    let room = shown.room;
    let of = |class| {
        reading
            .blocks
            .iter()
            .filter(move |block| block.class == class)
    };
    let first = of(BlockClass::Failure)
        .chain(of(BlockClass::Warning))
        .chain(of(BlockClass::Note))
        .next();
    let last = of(BlockClass::Failure).next_back();
    let (border, total) = (shown.view.stdout_lines(), shown.view.total_lines());
    // Both keep their share before any other line takes room.
    if let Some(block) = first {
        shown.take_start(block, room / 3)?;
    }
    if let Some(block) = last {
        shown.take_start(block, room / 6)?;
    }
    if let Some(unknown) = reading.unknown {
        shown.take(unknown, total, room / 6, false)?;
    } else if first.is_none() {
        shown.take(1, total, room / 4, false)?;
    }
    // The end of each stream, where the final error is.
    if border < total {
        shown.take(border + 1, total, room / 6, true)?;
    }
    if border > 0 {
        shown.take(1, border, room / 6, true)?;
    }
    for block in of(BlockClass::Failure)
        .chain(of(BlockClass::Warning))
        .chain(of(BlockClass::Note))
    {
        if block.bytes + GROUP_BYTES <= shown.room {
            shown.take(block.first, block.last, shown.room, false)?;
        }
    }
    Ok(())
}

fn end_words(end: &CheckEnd) -> String {
    match end {
        CheckEnd::Exited(code) => format!("the check itself exited {code}"),
        CheckEnd::Signal => "a signal ended the check itself".to_owned(),
        CheckEnd::TimedOut => "the check itself was stopped at its time limit".to_owned(),
        CheckEnd::Cancelled => "the check itself was stopped from outside".to_owned(),
        CheckEnd::NotStarted(_) => "the check itself never ran".to_owned(),
        CheckEnd::Lost(_) => "how the check itself ended is unknown".to_owned(),
    }
}

/// The counts of a test run, a separate clause.
fn tests_words(record: &CheckRecord) -> String {
    record.tests.map_or_else(String::new, |tests| {
        let failed = if tests.failed > 0 {
            format!("{} failed, ", tests.failed)
        } else {
            String::new()
        };
        format!(
            "; {failed}{} passed, {} ignored, {} filtered out in {} suites",
            tests.passed, tests.ignored, tests.filtered_out, tests.suites
        )
    })
}

/// The counts of a pre-commit run, a separate clause.
fn hooks_words(record: &CheckRecord) -> String {
    record.hooks.map_or_else(String::new, |hooks| {
        let failed = if hooks.failed > 0 {
            format!("{} failed, ", hooks.failed)
        } else {
            String::new()
        };
        format!(
            "; hooks: {failed}{} passed, {} skipped",
            hooks.passed, hooks.skipped
        )
    })
}

fn command_words(start: &CheckStart) -> String {
    one_line(&start.command.join(" "), NAME_CHARS)
}

fn heading(record: &CheckRecord, directory: &str) -> String {
    let why = one_line(&record.why, WHY_CHARS);
    // The first line alone has to say why an exit 0 is no proof.
    let unproven = record.end == CheckEnd::Exited(0) && !record.verdict.is_success();
    let because = if unproven && !why.is_empty() {
        format!(", because {why}")
    } else {
        String::new()
    };
    let mut text = format!(
        "check {}: {}: {}; larch exits {}{because}{}{}; {} s\n",
        record.verdict.words(),
        command_words(&record.start),
        end_words(&record.end),
        record.exit,
        tests_words(record),
        hooks_words(record),
        record.seconds,
    );
    if because.is_empty() && !why.is_empty() {
        let _ = writeln!(text, "why: {why}");
    }
    if let Some(first) = &record.repeats {
        let _ = writeln!(text, "nothing ran for it: it counts on {first}");
    }
    let _ = writeln!(text, "log: {directory}");
    text
}

/// Which check `state` is of and what became of it.
#[must_use]
pub fn about(state: &CheckState, directory: &str) -> String {
    let (mut text, start) = match state {
        CheckState::Ended(record) => (heading(record, directory), &record.start),
        CheckState::Running(start) => (
            format!(
                "check still running: {}; it has no result yet\nlog: {directory}\n",
                command_words(start)
            ),
            start,
        ),
        CheckState::Unfinished(start) => (
            format!(
                "check without a result: {}; nothing of it runs any more, and how it ended is unknown\nlog: {directory}\n",
                command_words(start)
            ),
            start,
        ),
    };
    let _ = writeln!(
        text,
        "started {} in {}{}",
        started(start),
        one_line(&start.working_directory, NAME_CHARS),
        launch_words(start)
    );
    text
}

fn started(start: &CheckStart) -> String {
    i64::try_from(start.started_at)
        .ok()
        .and_then(|seconds| Timestamp::from_second(seconds).ok())
        .map_or_else(|| "at an unknown time".to_owned(), utc_seconds_z)
}

fn launch_words(start: &CheckStart) -> String {
    start
        .launch
        .as_ref()
        .map_or_else(String::new, |launch| format!(", launch {launch}"))
}

/// The records that may each be of the launch looked for, the newest first.
#[must_use]
pub fn several(records: &[(CheckState, String)]) -> String {
    let mut text = format!(
        "{} records are of this very check, and which one is of your launch can't be told: don't run it again on their word\n",
        records.len()
    );
    for (at, (state, directory)) in records.iter().enumerate() {
        let end = match state {
            CheckState::Ended(record) => record.verdict.words(),
            CheckState::Running(_) => "still running",
            CheckState::Unfinished(_) => "without a result, and nothing of it runs any more",
        };
        let start = state.start();
        let line = format!(
            "{directory}: started {}{}: {end}\n",
            started(start),
            launch_words(start)
        );
        if text.len() + line.len() + GROUP_BYTES > ANSWER_BYTES {
            let _ = writeln!(text, "and {} older ones", records.len() - at);
            break;
        }
        text.push_str(&line);
    }
    text
}

/// The whole answer. Without a view no output is shown, and the answer says so.
#[must_use]
pub fn render(
    record: &CheckRecord,
    reading: &Reading,
    directory: &str,
    view: Option<&dyn LineSource>,
) -> String {
    if record.repeats.is_some()
        || matches!(
            record.verdict,
            Verdict::Passed | Verdict::NotApplicable | Verdict::LeftToCi
        )
    {
        // Of an unread one the clause on the earlier run says it.
        let why = if record.why.is_empty() || record.verdict == Verdict::Unread {
            String::new()
        } else {
            format!("; {}", one_line(&record.why, WHY_CHARS))
        };
        let earlier = record.repeats.as_ref().map_or_else(String::new, |first| {
            let ended = if record.verdict == Verdict::Unread {
                format!("ended with 0 on this tree, and {UNREAD}")
            } else {
                "passed on this tree".to_owned()
            };
            format!("; not run again, the same check {ended} ({first})")
        });
        return format!(
            "check {}: {}{}{}{why}{earlier}; {} s; log {directory}\n",
            record.verdict.words(),
            command_words(&record.start),
            tests_words(record),
            hooks_words(record),
            record.seconds,
        );
    }
    let mut text = heading(record, directory);
    let Some(view) = view else {
        text.push_str("not shown: all of the output, which has no redacted form\n");
        return text;
    };
    let total = view.total_lines();
    if total == 0 {
        text.push_str("not shown: nothing; the check printed no output\n");
        return text;
    }
    let hidden = match reading.left_out {
        0 => String::new(),
        lines => format!("{lines} lines that may be a private key's, only in the raw log"),
    };
    // The line of what isn't shown takes at most this much.
    let left_words = 200 + directory.len() + hidden.len();
    let room = ANSWER_BYTES.saturating_sub(text.len() + left_words);
    let mut shown = Shown {
        view,
        lines: BTreeMap::new(),
        cut: BTreeSet::new(),
        room,
    };
    let whole =
        usize::try_from(view.total_bytes()).is_ok_and(|bytes| bytes + 2 * GROUP_BYTES <= room);
    let read = if whole {
        shown.take(1, total, room, false)
    } else {
        excerpt(&mut shown, reading)
    };
    if let Err(error) = read {
        let _ = writeln!(
            text,
            "not shown: the redacted output can't be read: {error}"
        );
        return text;
    }
    let left = total - shown.whole_lines();
    if left == 0 && hidden.is_empty() {
        text.push_str("not shown: nothing\n");
    } else if left == 0 {
        let _ = writeln!(text, "not shown: {hidden}");
    } else {
        let missing = |class, all: u64| {
            let held = reading
                .blocks
                .iter()
                .filter(|block| block.class == class && shown.holds(block))
                .count() as u64;
            all.saturating_sub(held)
        };
        let hidden = if hidden.is_empty() {
            hidden
        } else {
            hidden + ", "
        };
        let failures = reading.failures().map_or_else(
            || "unknown".to_owned(),
            |all| missing(BlockClass::Failure, all).to_string(),
        );
        let _ = writeln!(
            text,
            "not shown: {left} of {total} lines, {hidden}failures not shown: {failures}, warnings not shown: {}; read on: checks show --check {directory} --from <line>",
            missing(BlockClass::Warning, reading.warnings),
        );
    }
    text.push_str(&shown.text());
    text
}

/// One page of the redacted output of the check at `directory`, from line
/// `from` on, after `about`, which says what check it is.
///
/// # Errors
/// The view can't be read.
pub fn page(view: &dyn LineSource, from: u64, about: &str, directory: &str) -> io::Result<String> {
    let total = view.total_lines();
    let mut shown = Shown {
        view,
        lines: BTreeMap::new(),
        cut: BTreeSet::new(),
        room: ANSWER_BYTES.saturating_sub(200 + directory.len() + about.len()),
    };
    shown.take(from.max(1), total, usize::MAX, false)?;
    let last = shown.lines.keys().next_back().copied();
    let lines = match last {
        None => format!("no lines from {from} on: the output has {total}\n"),
        Some(last) if last < total => format!(
            "lines {from}-{last} of {total}; read on: checks show --check {directory} --from {}\n",
            last + 1
        ),
        Some(last) => format!("lines {from}-{last} of {total}, the end\n"),
    };
    let mut text = format!("{about}{lines}");
    text.push_str(&shown.text());
    Ok(text)
}
