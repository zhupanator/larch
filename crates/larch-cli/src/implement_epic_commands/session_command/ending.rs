//! The end of a session (#9740): the command winds down, writes and checks the
//! continuation, makes the last checkpoint and writes the hand-back that the
//! loop driver reads. Why it ends is on disk before that, so an end that was cut
//! off, or whose checkpoint failed, is made again as the same one.

use super::{
    Act, Driver, ENDS, Kind, approvals_left, argument,
    results::{NOTE, asked},
};
use crate::implement_epic_commands::{
    Run,
    carrying::{self, CONTINUED},
    debugging, deciding_alone, declined, instructions,
    instructions::WHOLE,
    outcomes, outside, progress,
    recovering::loop_of,
    review_anew,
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
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

/// The run's file with an end that isn't complete: its cause, why, and a line for
/// each thing that isn't settled.
pub(in crate::implement_epic_commands) const ENDING: &str = "ending";
/// How the line of an action begins that the session was given and didn't settle.
const OPEN: &str = "open ";
/// How the continuation's entry for one begins.
const UNSETTLED: &str = "Not settled by the session before: ";
/// How the continuation's line begins that says how the session ended.
const ENDED: &str = "The session ended `";
/// The run's file with what the last checkpoint left to the session.
const ASKED: &str = "checkpoint-asked";
/// How often the last checkpoint is made until the continuation agrees with it.
const PASSES: usize = 4;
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
            "wind-down" | "host" => SessionVerdict::Next,
            "limit" => SessionVerdict::Limit,
            "tripwire" => SessionVerdict::Tripwire,
            "phase-done" => SessionVerdict::Done,
            // `declined` too: only the operator can allow the call.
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
        lines.push(
            "when that is settled, it makes the same end again, and starts nothing before:"
                .to_owned(),
        );
        lines.push(format!("then session --run {}", argument(&run.dir)));
        Act::new(Kind::Judge, ENDS, "-", lines)
    }
}

fn not_made(why: &str) -> String {
    format!("the last checkpoint isn't made: {}", one_line(why))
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

/// What the continuation `text` says of where the run stood, but for its phase and how
/// its session ended.
fn where_it_stood(text: &str) -> Vec<String> {
    let [own, next, _] = CONTINUATION_HEADINGS;
    let lines = text.lines().skip_while(|line| line.trim_end() != own);
    let lines = lines.skip(1).take_while(|line| line.trim_end() != next);
    let told = |line: &&str| !line.starts_with(PHASE) && !line.starts_with(ENDED);
    let lines = lines
        .map(str::trim)
        .filter(told)
        .filter(|line| !line.trim().is_empty());
    lines.map(str::to_owned).collect()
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

/// What of a continuation stays in it when its entries don't fit.
struct Apart {
    /// Where the run stood, by the continuation that wasn't read.
    unread: Vec<String>,
    first: Vec<String>,
    /// The entry that stands for the instructions.
    rest: Vec<String>,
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
            // What keeps it from being complete was declined: it ends with what there is.
            let goes_on = declined::open(self.run)?
                .iter()
                .any(|one| one.of.name == ENDS);
            let unanswered = match self.wind_down(goes_on) {
                Ok(lines) => lines,
                Err(why) => return Ok(ending.incomplete(self.run, &why)),
            };
            // No epic is done while a question waits, so the last record is tried without.
            let taken = if goes_on && ending.verdict() == SessionVerdict::Done {
                declined::take_back(self.run, ENDS, "larch makes the last record once more")?
            } else {
                Vec::new()
            };
            let asked = match self.last_records(&ending, goes_on) {
                Ok(asked) => asked,
                Err(why) if self.run.exists(SUPERSEDED) => {
                    declined::ask_again(self.run, taken)?;
                    return Err(why);
                }
                // A phase without its last record isn't done.
                Err(why) if goes_on && ending.verdict() == SessionVerdict::Done => {
                    declined::ask_again(self.run, taken)?;
                    ending.left.insert(0, not_made(&why));
                    "declined".clone_into(&mut ending.cause);
                    "the epic is done, and what its last record needs was declined"
                        .clone_into(&mut ending.why);
                    continue;
                }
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
            let (file, bugs) = self.hand_back(&ending, &unanswered)?;
            super::super::open_costs::ended(self.run)?;
            larch_adapters::remove_file_if_present(&self.run.dir.join(ENDING))?;
            let mut lines = vec![
                format!("why {}", ending.why),
                format!("verdict {}", ending.verdict().as_str()),
                format!("hand-back {}", file.display()),
            ];
            lines.extend(ending.left);
            lines.extend(unanswered);
            // Only now that no cut-off end is made again: one that is noted is told by
            // no later session.
            if let Err(why) = bugs.listed(self.run) {
                let why = one_line(&why);
                lines.push(format!(
                    "larch bugs that the next session tells again: {why}"
                ));
            }
            return Ok(Act::new(Kind::End, &ending.cause, "-", lines));
        }
    }

    /// The act for a phase that is done while its epic isn't finished.
    fn unfinished(&self, ending: Ending) -> Act {
        let mut lines = vec![format!("why {}", ending.why)];
        lines.extend(ending.left);
        lines.push("when `finish` has closed the epic, it writes the hand-back:".to_owned());
        lines.push(format!("then session --run {}", self.run_argument()));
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
    /// the jobs that an owner left: those whose stop nobody answered. Where a call to put
    /// that right was declined, it `goes_on`, and says what wasn't done.
    fn wind_down(&self, goes_on: bool) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        for step in left_running(self.run)? {
            if let Err(why) = self.off_the_list(&step) {
                if !goes_on {
                    return Err(why);
                }
                // No continuation stands while a step of it is taken for running.
                self.unlist(&step)?;
                lines.push(format!("{step} isn't given up in order: {why}"));
            }
        }
        match self.verb(&["stop-jobs", "--run", &self.run_dir()]) {
            Ok(done) => {
                let unanswered = |line: &String| line.starts_with("unanswered ");
                lines.extend(done.lines.into_iter().filter(unanswered));
            }
            Err(why) if goes_on => lines.push(format!("what still runs is unknown: {why}")),
            Err(why) => return Err(why),
        }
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
    /// leaves to a session. Where a call for the checkpoint was declined, it `goes_on`
    /// without.
    fn last_records(&self, ending: &Ending, goes_on: bool) -> Result<Vec<String>, String> {
        let run = self.run_dir();
        // What an earlier checkpoint published says nothing of the last one's costs.
        let none_yet = || super::super::open_costs::published(self.run, false);
        none_yet()?;
        if ending.verdict() == SessionVerdict::Done {
            return self
                .verb(&["checkpoint", "--run", &run, "--epic-closed"])
                .map(|done| asked(&done.lines));
        }
        let file = self.run.dir.join("continue.md");
        let path = file.display().to_string();
        // The entries that the session was given and didn't read are the next one's.
        if let Some(unread) = self.unread()? {
            let (text, _) = carrying::given(self.run, unread.file().map(Path::new))?;
            self.run.write(CONTINUED, &text.unwrap_or_default())?;
        }
        // The continuation says what the checkpoint asks for, and the epic has the
        // questions it asked: both are written again until nothing is new.
        for _ in 0..PASSES {
            let before = (self.run.read_kept(ASKED)?, self.run.waiting()?);
            write_atomic(&file, &self.continuation_text(ending)?)?;
            let kept = self.verb(&["continuation", "--run", &run, "--file", &path])?;
            if let Some(left) = kept.lines.iter().find(|line| line.starts_with("left ")) {
                return Err(format!("the continuation dropped an entry: {left}"));
            }
            let superseded = self.run.read_kept(SUPERSEDED)?;
            if !superseded.is_empty() {
                // It may write nothing of the epic.
                return Ok(vec![not_made(&superseded)]);
            }
            if finished(self.run)? {
                // A question in a closed epic would keep the loop from taking it for done.
                return Ok(Vec::new());
            }
            none_yet()?;
            let done = match self.verb(&["checkpoint", "--run", &run]) {
                Ok(done) => done,
                Err(why) if goes_on && !self.run.exists(SUPERSEDED) => {
                    return Ok(vec![not_made(&why)]);
                }
                Err(why) => return Err(why),
            };
            let asked = self.keep_asked(&done.lines)?;
            if (self.run.read_kept(ASKED)?, self.run.waiting()?) == before {
                return Ok(asked);
            }
        }
        Err("what the checkpoint asks for changed at each try".to_owned())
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
        let unread = if self.unread()?.is_some() {
            where_it_stood(&self.run.read_kept(CONTINUED)?)
        } else {
            Vec::new()
        };
        let stands = |why: &str, unread: &[String]| -> Result<Vec<String>, String> {
            let mut lines = Vec::new();
            if let Some(progress) = progress::of_run(self.run)? {
                lines.push(format!("{PHASE}{}", progress.position));
            }
            let verdict = ending.verdict().as_str();
            lines.push(format!("{ENDED}{verdict}`: {why}"));
            let steps = steps_line(&self.run.table()?);
            // Their directories come first: the next session takes a file from the first
            // that has it.
            lines.extend(unread.iter().filter(|line| **line != steps).cloned());
            lines.push(steps);
            if !dirs.is_empty() {
                lines.push(format!("Under way or just recorded: {}", dirs.join(", ")));
            }
            Ok(lines)
        };
        let [first, rest] = instructions::open_entries(self.run)?;
        let file = self.run.dir.join("continue.md");
        let holds = |text: &str| check_continuation_file(self.run, &file, text).is_ok();
        // The next session settles what this one was asked and didn't answer. A
        // line that no continuation can hold is in the hand-back.
        let mut unsettled = Vec::new();
        // One that the session read, and didn't settle, may stand among others.
        let read = |open: &str| {
            first.iter().any(|entry| {
                let entry = entry.strip_prefix("- ").unwrap_or(entry);
                entry
                    .strip_prefix(UNSETTLED)
                    .is_some_and(|all| format!("; {all}; ").contains(&format!("; {open}; ")))
            })
        };
        for open in self.unsettled(ending)? {
            if read(&open) {
                continue;
            }
            let entry = format!("- {UNSETTLED}{open}");
            let held = holds(&render([
                stands(&ending.cause, &unread)?,
                vec![entry.clone()],
                Vec::new(),
            ]));
            let short = open.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let entry = if held {
                entry
            } else {
                format!("- {UNSETTLED}{short}; its hand-back says more")
            };
            if !first.contains(&entry) && !unsettled.contains(&entry) {
                unsettled.push(entry);
            }
        }
        // Many of them share one line.
        let all: Vec<&str> = (unsettled.iter())
            .filter_map(|entry| entry.strip_prefix("- ")?.strip_prefix(UNSETTLED))
            .collect();
        let joined = match all.len() {
            0 => Vec::new(),
            _ => vec![format!("- {UNSETTLED}{}", all.join("; "))],
        };
        // A reason may quote what a continuation can't hold, too.
        let short = format!("{}; the session's hand-back says more", ending.cause);
        let mut text = String::new();
        for why in [&ending.why, &short] {
            for open in [&unsettled, &joined] {
                let mut parts = [stands(why, &unread)?, first.clone(), rest.clone()];
                parts[1].extend(open.iter().cloned());
                text = render(parts.clone());
                if text.lines().count() > CONTINUATION_LINES {
                    // Every word stays, one line for each entry.
                    for entry in parts[1..].iter_mut().flatten() {
                        *entry = one_line(entry);
                    }
                    text = render(parts);
                }
                if holds(&text) {
                    return Ok(text);
                }
            }
        }
        let apart = self.set_apart([unread, first, rest], &joined)?;
        for why in [&ending.why, &short] {
            let stands = stands(why, &apart.unread)?;
            text = render([stands, apart.first.clone(), apart.rest.clone()]);
            if holds(&text) {
                break;
            }
        }
        Ok(text)
    }

    /// Keep what a continuation has no room for in [`WHOLE`], under its own headings: the
    /// lines of where the run stood, the entries of `First` and the instructions. The lines
    /// name directories that the next session takes files from, so they stay in the
    /// continuation too, on one line.
    fn set_apart(&self, parts: [Vec<String>; 3], joined: &[String]) -> Result<Apart, String> {
        let file = self.run.dir.join(WHOLE);
        let named = |entries: &[String], heading: &str, then: &str| {
            (!entries.is_empty()).then(|| {
                format!(
                    "- Read `{}`: the {} under `{heading}` there don't fit here and hold as if \
                     they stood here.{then}",
                    file.display(),
                    entries.len()
                )
            })
        };
        let [stood, first, rest] = &parts;
        let one = stood.join("; ");
        let done = " This one is done when all of them are.";
        let apart = Apart {
            unread: (!one.is_empty()).then_some(one).into_iter().collect(),
            first: (named(first, "First", done).into_iter())
                .chain(joined.iter().cloned())
                .collect(),
            rest: named(rest, "Instructions", "").into_iter().collect(),
        };
        // An empty line between them keeps each paragraph an entry of its own.
        let parts = parts.map(|part| part.into_iter().map(|entry| entry + "\n").collect());
        self.run.write(WHOLE, &render(parts))?;
        Ok(apart)
    }

    /// What the session was asked and didn't settle, one line for each. A result's
    /// own file comes along with its step's directory.
    fn unsettled(&self, ending: &Ending) -> Result<Vec<String>, String> {
        let kept = self.asked_by_results()?;
        let open = (ending.left.iter())
            .filter_map(|line| line.strip_prefix(OPEN))
            .filter(|open| !kept.iter().any(|key| open.starts_with(key.as_str())));
        let asked = self.run.read_kept(ASKED)?;
        let asked = (asked.lines()).map(|line| line.strip_prefix(NOTE).unwrap_or(line));
        Ok(open.chain(asked).map(one_line).collect())
    }

    /// Write the hand-back for the loop driver, last of all. With it come
    /// larch's bugs in it, to be noted as handed back.
    fn hand_back(
        &self,
        ending: &Ending,
        unanswered: &[String],
    ) -> Result<(PathBuf, debugging::Left), String> {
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
        // First, since only the operator can go on from there.
        report.extend(declined::told(self.run)?);
        report.extend(review_anew::told(self.run)?);
        report.extend(super::super::assignments::differences(self.run)?);
        report.extend(outside::links_left(self.run)?);
        report.extend(super::super::open_costs::told(self.run)?);
        report.extend(deciding_alone::told(self.run)?);
        report.extend(unanswered.iter().chain(&ending.left).cloned());
        let most = HANDBACK_LINES - KEY_LINES - NOTICE_LINES;
        if report.len() > most {
            let more = report.len() - most + 1;
            report.truncate(most - 1);
            report.push(format!(
                "and {more} more in the epic's waiting list and state, and in the files `alone` of the run and `{}` and `{}` of its loop",
                deciding_alone::OF_NO_STEP,
                declined::DECLINED
            ));
        }
        // The debugger's. A record that can't be read keeps no session from ending.
        let bugs = debugging::left(self.run).unwrap_or_else(|why| {
            report.push(format!("larch bugs that can't be read: {}", one_line(&why)));
            debugging::Left::default()
        });
        report.extend(bugs.lines());
        for line in report {
            let _ = writeln!(text, "{}", one_line(&line));
        }
        parse_session_for(&text, n, self.run.protocol()?)?;
        let dir = loop_of(self.run).unwrap_or_else(|| self.run.dir.clone());
        let file = dir.join(format!("session-{n}.md"));
        write_atomic(&file, &text)?;
        Ok((file, bugs))
    }
}
