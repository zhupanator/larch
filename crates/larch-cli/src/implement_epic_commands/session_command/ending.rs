//! The end of a session (#9740): the command winds down, writes and checks the
//! continuation, makes the last checkpoint and writes the hand-back that the
//! loop driver reads. Why it ends is on disk before that, so an end that was cut
//! off, or whose checkpoint failed, is made again as the same one.

use super::{Act, Driver, Kind, approvals_left, results::asked};
use crate::implement_epic_commands::{
    Run, instructions, outcomes, progress,
    recovering::loop_of,
    revision::SUPERSEDED,
    steps::{check_continuation_file, left_running, owed_names},
    write_atomic,
};
use larch_core::implement_epic::{
    blocks::{CONTINUATION_HEADINGS, is_done_summary, steps_line},
    looping::{HANDBACK_LINES, NOTICE_LINES, SessionVerdict, parse_session_for},
    phases::PHASE,
    settings::limits::CONTINUATION_LINES,
    table::one_line,
};
use std::{fmt::Write as _, path::PathBuf};

/// The run's file with an end that isn't complete: its cause, why, and a line for
/// each thing that isn't settled.
const ENDING: &str = "ending";
/// How the line of an action begins that the session was given and didn't settle.
const OPEN: &str = "open ";
/// How the continuation's entry for one begins.
const UNSETTLED: &str = "Not settled by the session before: ";
/// The run's file with what the last checkpoint left to the session.
const ASKED: &str = "checkpoint-asked";
/// The hand-back's lines that are neither of its report nor of the notices.
const KEY_LINES: usize = 6;

/// Why a session ends.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Ending {
    pub cause: String,
    pub why: String,
    pub left: Vec<String>,
}

impl Ending {
    /// What the loop driver does next, by the cause.
    fn verdict(&self) -> SessionVerdict {
        match self.cause.as_str() {
            "wind-down" => SessionVerdict::Next,
            "limit" => SessionVerdict::Limit,
            "tripwire" => SessionVerdict::Tripwire,
            "phase-done" => SessionVerdict::Done,
            _ => SessionVerdict::Blocked,
        }
    }

    fn render(&self) -> String {
        let mut text = format!("{}\n{}\n", self.cause, one_line(&self.why));
        for line in &self.left {
            let _ = writeln!(text, "{}", one_line(line));
        }
        text
    }

    /// The end that `run` began and didn't complete.
    pub(super) fn begun(run: &Run) -> Result<Option<Self>, String> {
        let text = run.read_kept(ENDING)?;
        let mut lines = text.lines().map(str::to_owned);
        Ok(lines.next().zip(lines.next()).map(|(cause, why)| Self {
            cause,
            why,
            left: lines.collect(),
        }))
    }

    /// The act for an end that `why` keeps from being complete.
    fn incomplete(&self, run: &Run, why: &str) -> Act {
        let mut lines = vec![
            format!("why the session can't end yet: {}", one_line(why)),
            format!("ends {} {}", self.cause, self.why),
        ];
        lines.extend(self.left.iter().cloned());
        lines.push(format!(
            "then settle that and run session --run {}: it makes the same end again, and starts nothing before",
            run.dir.display()
        ));
        Act::new(Kind::Judge, "ending", "-", lines)
    }
}

/// Whether `finish` completed the epic of `run`: it wrote the summary.
fn finished(run: &Run) -> Result<bool, String> {
    let text = run.read_kept("summary.md")?;
    let url = text
        .lines()
        .next()
        .and_then(|line| line.split(' ').next_back());
    Ok(url.is_some_and(|url| is_done_summary(&text, url)))
}

/// Under each heading its paragraphs, `none.` for none.
fn render(parts: [Vec<String>; 3]) -> String {
    let mut text = String::new();
    for (heading, entries) in CONTINUATION_HEADINGS.iter().zip(parts) {
        let _ = writeln!(text, "{heading}");
        if entries.is_empty() {
            text += "none.\n";
        }
        for entry in entries {
            let _ = writeln!(text, "{entry}");
        }
    }
    text
}

impl Driver<'_> {
    /// The act that ends the session for `ending`, once all of it is on record,
    /// or what keeps it from being complete.
    ///
    /// # Errors
    /// Names a run file that can't be read or written: the next call goes on.
    pub(super) fn conclude(&self, mut ending: Ending) -> Result<Act, String> {
        loop {
            if ending.cause == "phase-done" && !finished(self.run)? {
                larch_adapters::remove_file_if_present(&self.run.dir.join(ENDING))?;
                return Ok(self.unfinished(ending));
            }
            self.run.write(ENDING, &ending.render())?;
            let unanswered = match self.wind_down() {
                Ok(lines) => lines,
                Err(why) => return Ok(ending.incomplete(self.run, &why)),
            };
            let asked = match self.last_records(&ending, false) {
                Ok(asked) => asked,
                Err(why) if self.run.exists(SUPERSEDED) => return Err(why),
                Err(why) => return Ok(ending.incomplete(self.run, &why)),
            };
            // The checkpoint restores approvals and prices the run: what it found
            // is a stronger reason than the one the session began to end for.
            if let Some((cause, why)) = self.forced()?
                && cause != ending.cause
                && ending.cause != "blocked"
            {
                ending
                    .left
                    .insert(0, format!("ended {} {}", ending.cause, ending.why));
                (ending.cause, ending.why) = (cause.to_owned(), why);
                continue;
            }
            ending.left.extend(asked);
            let file = self.hand_back(&ending, &unanswered)?;
            larch_adapters::remove_file_if_present(&self.run.dir.join(ENDING))?;
            let mut lines = vec![
                format!("why {}", ending.why),
                format!("verdict {}", ending.verdict().as_str()),
                format!("hand-back {}", file.display()),
            ];
            lines.extend(ending.left);
            lines.extend(unanswered);
            return Ok(Act::new(Kind::End, &ending.cause, "-", lines));
        }
    }

    /// The act for a phase that is done while its epic isn't finished.
    fn unfinished(&self, ending: Ending) -> Act {
        let mut lines = vec![format!("why {}", ending.why)];
        lines.extend(ending.left);
        lines.push(format!(
            "then once `finish` closed the epic, session --run {}: it writes the hand-back",
            self.run_dir()
        ));
        Act::new(Kind::End, &ending.cause, "-", lines)
    }

    /// What stops the run whatever the scheduler says: a merge gate that may
    /// still be open comes before the tripwire.
    pub(super) fn forced(&self) -> Result<Option<(&'static str, String)>, String> {
        let approvals = approvals_left(self.run);
        if !approvals.is_empty() {
            return Ok(Some((
                "blocked",
                format!("failed: {}", one_line(&approvals)),
            )));
        }
        let trip = self.run.read_kept("tripped")?;
        let why = one_line(trip.lines().next().unwrap_or("-"));
        Ok(self.run.exists("tripped").then_some(("tripwire", why)))
    }

    /// Give up each step that nobody will hand back in this session, and stop
    /// the jobs that an owner left: those whose stop nobody answered.
    fn wind_down(&self) -> Result<Vec<String>, String> {
        for step in left_running(self.run)? {
            self.off_the_list(&step)?;
        }
        let mut lines = self.verb(&["stop-jobs", "--run", &self.run_dir()])?.lines;
        lines.retain(|line| line.starts_with("unanswered "));
        Ok(lines)
    }

    /// Keep what the checkpoint of `lines` leaves to the session: a note for each.
    pub(super) fn keep_asked(&self, lines: &[String]) -> Result<Vec<String>, String> {
        let asked = asked(lines);
        let mut text = asked.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        self.run.write(ASKED, &text)?;
        Ok(asked)
    }

    /// The keys of the actions that a result's file still asks for.
    fn asked_by_results(&self) -> Result<Vec<String>, String> {
        let mut keys = Vec::new();
        for step in &self.run.table()?.steps {
            let kept = outcomes::read(&self.dir(&step.name))?;
            if let Some(kept) = kept.filter(|kept| !kept.lines.is_empty()) {
                keys.push(format!("judge {} ", kept.name));
            }
        }
        Ok(keys)
    }

    /// Write and check the continuation, and make the last checkpoint: what that
    /// leaves to a session.
    fn last_records(&self, ending: &Ending, again: bool) -> Result<Vec<String>, String> {
        let run = self.run_dir();
        if ending.verdict() == SessionVerdict::Done {
            return self
                .verb(&["checkpoint", "--run", &run, "--epic-closed"])
                .map(|done| asked(&done.lines));
        }
        let file = self.run.dir.join("continue.md");
        let path = file.display().to_string();
        let before = self.run.read_kept(ASKED)?;
        write_atomic(&file, &self.continuation_text(ending)?)?;
        let kept = self.verb(&["continuation", "--run", &run, "--file", &path])?;
        if let Some(left) = kept.lines.iter().find(|line| line.starts_with("left ")) {
            return Err(format!("the continuation dropped an entry: {left}"));
        }
        let done = self.verb(&["checkpoint", "--run", &run])?;
        let asked = self.keep_asked(&done.lines)?;
        if !again && self.run.read_kept(ASKED)? != before {
            // The continuation says it too, for the next session.
            return self.last_records(ending, true);
        }
        Ok(asked)
    }

    /// The continuation: where the run stands from its own records, and the open
    /// entries of the one it read, as they are.
    fn continuation_text(&self, ending: &Ending) -> Result<String, String> {
        let mut dirs: Vec<String> = Vec::new();
        for owed in owed_names(self.run)? {
            let dir = self.run.dir.join("steps").join(&owed.step);
            let dir = format!("`{}`", dir.display());
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        let stands = |why: &str| -> Result<Vec<String>, String> {
            let mut lines = Vec::new();
            if let Some(progress) = progress::of_run(self.run)? {
                lines.push(format!("{PHASE}{}", progress.position));
            }
            let verdict = ending.verdict().as_str();
            lines.push(format!("The session ended `{verdict}`: {why}"));
            lines.push(steps_line(&self.run.table()?));
            if !dirs.is_empty() {
                lines.push(format!("Under way or just recorded: {}", dirs.join(", ")));
            }
            Ok(lines)
        };
        let [mut first, mut rest] = instructions::open_entries(self.run)?;
        let file = self.run.dir.join("continue.md");
        // The next session settles what this one was asked and didn't answer. A
        // line that no continuation can hold is in the hand-back. A result's own
        // file comes along with its step's directory.
        let kept = self.asked_by_results()?;
        let open = (ending.left.iter())
            .filter_map(|line| line.strip_prefix(OPEN))
            .filter(|open| !kept.iter().any(|key| open.starts_with(key.as_str())))
            .map(str::to_owned);
        let asked = self.run.read_kept(ASKED)?;
        for open in open.chain(asked.lines().map(|line| {
            let line = line.strip_prefix("note checkpoint: ").unwrap_or(line);
            line.to_owned()
        })) {
            let entry = format!("- {UNSETTLED}{}", one_line(&open));
            let alone = render([stands(&ending.cause)?, vec![entry.clone()], Vec::new()]);
            let entry = if check_continuation_file(self.run, &file, &alone).is_ok() {
                entry
            } else {
                let short = open.split(' ').take(2).collect::<Vec<_>>().join(" ");
                format!("- {UNSETTLED}{short}; its hand-back says more")
            };
            if !first.contains(&entry) {
                first.push(entry);
            }
        }
        let mut text = render([stands(&ending.why)?, first.clone(), rest.clone()]);
        if text.lines().count() > CONTINUATION_LINES {
            // Every word stays, one line for each entry.
            for entry in first.iter_mut().chain(&mut rest) {
                *entry = one_line(entry);
            }
            text = render([stands(&ending.why)?, first.clone(), rest.clone()]);
        }
        if check_continuation_file(self.run, &file, &text).is_ok() {
            return Ok(text);
        }
        // A reason may quote what a continuation can't hold. The hand-back has it.
        let why = format!("{}; the session's hand-back says more", ending.cause);
        Ok(render([stands(&why)?, first, rest]))
    }

    /// Write the hand-back for the loop driver, last of all.
    fn hand_back(&self, ending: &Ending, unanswered: &[String]) -> Result<PathBuf, String> {
        let (n, _) = self.run.session();
        let verdict = ending.verdict();
        let path = |name: &str, given: bool| {
            let path = self.run.dir.join(name);
            if given {
                path.display().to_string()
            } else {
                "none".to_owned()
            }
        };
        let done = verdict == SessionVerdict::Done;
        let mut text = format!(
            "session: {n}\nverdict: {}\nrun: {}\ncontinuation: {}\nsummary: {}\nwhy: {}\n",
            verdict.as_str(),
            self.run_dir(),
            path("continue.md", !done),
            path("summary.md", done),
            one_line(&ending.why)
        );
        let mut report = vec![steps_line(&self.run.table()?)];
        report.extend(unanswered.iter().chain(&ending.left).cloned());
        let most = HANDBACK_LINES - KEY_LINES - NOTICE_LINES;
        if report.len() > most {
            let more = report.len() - most + 1;
            report.truncate(most - 1);
            report.push(format!(
                "and {more} more in the epic's waiting list and state"
            ));
        }
        for line in report {
            let _ = writeln!(text, "{}", one_line(&line));
        }
        parse_session_for(&text, n, self.run.protocol()?)?;
        let dir = loop_of(self.run).unwrap_or_else(|| self.run.dir.clone());
        let file = dir.join(format!("session-{n}.md"));
        write_atomic(&file, &text)?;
        Ok(file)
    }
}
