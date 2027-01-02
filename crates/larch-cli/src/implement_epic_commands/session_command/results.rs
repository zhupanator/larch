//! The recording of results by the session command (#9740): it records what an
//! agent or a job of a step left, once, keeps what that asks of the session,
//! and checkpoints it.

use super::{Act, Driver, Kind, View};
use crate::implement_epic_commands::{
    Outcome, Run,
    checkpoint::NOSTEP,
    deciding_alone, declined,
    outcomes::{self, OUTCOME},
    replying::modified,
    revision::SUPERSEDED,
    rule_change,
    session_requests::SKILL,
};
use larch_core::{
    implement_epic::{
        handback::short,
        table::{Step, StepKind, one_line},
    },
    shell_quote,
};
use std::path::Path;

/// Ends the name of a result that was refused, and is not recorded.
pub(super) const REFUSED: &str = ":refused";

/// Whose result it is.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Of {
    /// An agent's hand-back.
    Agent,
    /// The same, recorded before with none of its lines kept.
    Known,
    /// The output of a job.
    Job,
}

/// The verb that records what an agent of `role` hands back.
pub(super) fn record_verb(role: &str) -> &'static str {
    if role == SKILL {
        "skill-record"
    } else {
        "record"
    }
}

fn verb_of(step: &Step) -> &'static str {
    record_verb(if step.kind == StepKind::Skill {
        SKILL
    } else {
        ""
    })
}

impl Driver<'_> {
    /// Record the result `name` of `step` with `words`, at most once in a call
    /// of the command: what the forge kept back is tried again at the next one.
    ///
    /// # Errors
    /// Names a file of the step that can't be read or written.
    pub(super) fn record_result(
        &self,
        (step, name, of): (&str, &str, Of),
        words: &[&str],
        view: &mut View,
    ) -> Result<(), String> {
        if view.barred {
            view.stop(step, &format!("{name} handed back, recorded later"));
            return Ok(());
        }
        if !self.tried.borrow_mut().insert(name.to_owned()) {
            view.hold(step, &format!("{name} handed back, not recorded yet"));
            return Ok(());
        }
        let dir = self.dir(step);
        // The lines of the result before it are the session's to settle first.
        if outcomes::waits(&dir)? {
            view.stop(step, &format!("{name} handed back, recorded later"));
            return Ok(());
        }
        let done = self.verb(words);
        let mut name = name.to_owned();
        let lines = match done {
            Ok(Outcome { lines, code: 0 }) => {
                let again = lines.iter().any(|line| line.starts_with("replay "));
                let lines = self.whole(step, &dir, of, again, lines)?;
                self.went_through(step, of, &lines)?;
                self.without_rules((step, &dir), lines)
            }
            Ok(Outcome { lines, .. }) => {
                let why = lines.last().map_or("-", String::as_str);
                view.hold(step, &format!("{name} not recorded whole: {why}"));
                return Ok(());
            }
            Err(why) if of == Of::Known => {
                let mut lines = self.whole(step, &dir, of, true, Vec::new())?;
                self.went_through(step, of, &lines)?;
                lines.push(format!("refused {why}"));
                lines
            }
            Err(why) => {
                name.push_str(REFUSED);
                vec![format!("refused {why}")]
            }
        };
        outcomes::keep(&dir, &name, &lines)?;
        view.taken = true;
        Ok(())
    }

    /// `lines` without those of a rule in the step's way and of what passes by itself,
    /// each of which is filed or put on the waiting list here. One that can't be is left, with why.
    fn without_rules(&self, at: (&str, &Path), lines: Vec<String>) -> Vec<String> {
        let settled = |line: &String| {
            Ok::<_, String>(
                deciding_alone::takes(self.run, at.0, line)?
                    || rule_change::settle(self.run, at, line, &|words| self.verb(words))?,
            )
        };
        (lines.into_iter())
            .filter_map(|line| match settled(&line) {
                Ok(true) => None,
                Ok(false) => Some(line),
                Err(why) => Some(format!("{line}: not dealt with: {why}")),
            })
            .collect()
    }

    /// Settle the calls of `step`'s owner that were declined before, where the `lines` of its
    /// hand-back tell of none, also of one that was recorded while nobody took its lines.
    fn went_through(&self, step: &str, of: Of, lines: &[String]) -> Result<(), String> {
        let is_declined = |line: &String| line.starts_with(declined::SAID);
        if of == Of::Job || lines.iter().any(is_declined) {
            return Ok(());
        }
        declined::went_through(self.run, step)
    }

    /// Every line of a recording, made `again` or not.
    fn whole(
        &self,
        step: &str,
        dir: &Path,
        of: Of,
        again: bool,
        mut lines: Vec<String>,
    ) -> Result<Vec<String>, String> {
        if of == Of::Known || (again && of == Of::Agent) {
            return outcomes::made_again(self.run, step, dir, lines);
        }
        if again {
            lines.extend(outcomes::owed_approvals(self.run, step)?);
        }
        Ok(lines)
    }

    /// Record the hand-back of `step` that the scheduler names.
    ///
    /// # Errors
    /// As [`Self::record_result`].
    pub(super) fn record_named(&self, step: &Step, view: &mut View) -> Result<(), String> {
        let text = super::super::read_file(&self.dir(&step.name).join("handback.md"))?;
        let request = short::body(&text).map_or_else(|_| step.name.clone(), |(name, _)| name);
        self.record_agent(step, (&request, Of::Agent), view)
    }

    fn record_agent(
        &self,
        step: &Step,
        (name, of): (&str, Of),
        view: &mut View,
    ) -> Result<(), String> {
        let run = self.run_dir();
        let words = [verb_of(step), "--run", &run, "--step", &step.name];
        self.record_result((&step.name, name, of), &words, view)
    }

    /// What the last recorded result of `step` still asks of the session, and
    /// whether that result was refused.
    ///
    /// # Errors
    /// Names a file of the step that can't be read.
    pub(super) fn outcome(&self, step: &Step, dir: &Path, view: &mut View) -> Result<bool, String> {
        if let Some(name) = outcomes::missing(self.run, dir)? {
            self.record_agent(step, (&name, Of::Known), view)?;
            return Ok(false);
        }
        let saved = modified(&self.run.dir.join("checkpointed"));
        if modified(&dir.join(OUTCOME)) > saved {
            view.unsaved.push(step.name.clone());
        }
        let Some(kept) = outcomes::read(dir)?.filter(|kept| !kept.lines.is_empty()) else {
            return Ok(false);
        };
        let name = &kept.name;
        view.stop(&step.name, &format!("{name} recorded, its lines wait"));
        let refused = name.ends_with(REFUSED);
        let why = if refused {
            "why its result was refused, and is not recorded"
        } else {
            "why its result is recorded, and asks for a judgment"
        };
        let mut lines = vec![why.to_owned()];
        for line in &kept.lines {
            lines.push(format!("line {line}"));
            let asked = line.strip_prefix("escalate question ");
            let Some(asked) = asked else { continue };
            lines.extend(self.before(std::slice::from_ref(&step.name), asked)?);
            lines.push(format!(
                "decide settle-alone --run {} --step {} --asked {} --decision <what> --why <why>",
                shell_quote(&self.run_dir()),
                step.name,
                shell_quote(asked)
            ));
        }
        lines.push(format!(
            "then session --run {} --done {name}",
            self.run_argument()
        ));
        view.acts
            .push(Act::new(Kind::Judge, name, &kept.lines.join(" "), lines));
        Ok(refused)
    }

    /// Checkpoint what was recorded since the last one, once in a call: a note
    /// for each thing it leaves to the session, or why it failed.
    pub(super) fn checkpoint(&self, view: &View) -> Vec<String> {
        if view.unsaved.is_empty()
            || view.barred
            || !self.tried.borrow_mut().insert("checkpoint".to_owned())
        {
            return Vec::new();
        }
        match self.verb(&["checkpoint", "--run", &self.run_dir()]) {
            Ok(done) => match self.keep_asked(&done.lines) {
                Ok(asked) => asked,
                Err(why) => vec![format!("note {}", one_line(&why))],
            },
            Err(why) => vec![format!("note checkpoint failed: {}", one_line(&why))],
        }
    }
}

/// How a note of a checkpoint begins.
pub(super) const NOTE: &str = "note checkpoint: ";

/// A note for each line of a checkpoint that asks the session for something.
pub(in crate::implement_epic_commands) fn asked(lines: &[String]) -> Vec<String> {
    let asks = |line: &&String| {
        let mut words = line.split(' ');
        match words.next() {
            Some(NOSTEP) => true,
            // Any other difference is repaired, asked of the operator, or left so.
            Some("differs") => line.contains(" not repaired: "),
            Some("comment" | "driver.tsv" | "entries" | "plan") => {
                words.any(|word| matches!(word, "refused" | "unkept" | "unnoted"))
            }
            _ => false,
        }
    };
    (lines.iter().filter(asks))
        .map(|line| format!("{NOTE}{}", one_line(line)))
        .collect()
}

/// Say that the session acted on the result `name` of the step directory
/// `dir`.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn acted_on(dir: &Path, name: &str) -> Result<(), String> {
    if outcomes::read(dir)?.is_some_and(|kept| kept.name == name && !kept.lines.is_empty()) {
        outcomes::keep(dir, name, &[])?;
    }
    Ok(())
}

/// The act for a run whose state another session has gone past: nothing but a new
/// run may go on.
pub(super) fn superseded(run: &Run) -> Result<Option<Act>, String> {
    let why = run.read_kept(SUPERSEDED)?;
    Ok((!why.is_empty()).then(|| Act::judge("superseded", &why)))
}
