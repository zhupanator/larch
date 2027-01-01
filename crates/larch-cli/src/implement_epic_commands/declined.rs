//! What the host, or a person, declined in this session (#10699).
//!
//! A declined call stops only what needs it. The run keeps the action that it was for, and
//! the operator is asked at the wall `approval`. While that question waits, the session
//! gives the action to nobody again. The next session takes the question back and gives the
//! action once more, since the permission may have changed.
//!
//! The operator's words whose action was declined hold all the same: every brief has them
//! from the run's own record, which nothing public shows.

use super::{
    Run,
    deciding_alone::{asked_before, give_up_steps, tell, withdraw},
    recovering::is_answered,
    waitlist::ask_once,
};
use larch_core::implement_epic::{
    deciding::{at_wall, declined_again, declined_call, is_declined},
    is_token,
    table::{WaitingKind, one_line},
};
use std::fmt::Write as _;

/// The run's file of them: the question that asks the operator, the action, the id of the
/// inbox's line or `-`, the call, why, and the operator's words or `-`.
const DECLINED: &str = "declined.tsv";

/// A call that was declined, for the action `of`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Declined {
    question: String,
    pub of: String,
    /// The line of the inbox that the action was about, or `-`.
    pub word: String,
    pub call: String,
    why: String,
    /// The operator's words in that line, or `-`.
    words: String,
}

impl Declined {
    fn parse(line: &str) -> Option<Self> {
        let cells = line.split('\t').map(str::to_owned).collect::<Vec<_>>();
        let [question, of, word, call, why, words] = cells.try_into().ok()?;
        Some(Self {
            question,
            of,
            word,
            call,
            why,
            words,
        })
    }

    /// What it was for, in words that may be public.
    fn what(&self) -> String {
        what(&self.of, &self.word)
    }

    /// What of it may be public.
    pub(super) fn public(&self) -> String {
        format!("`{}` for {}", self.call, self.what())
    }
}

fn what(of: &str, word: &str) -> String {
    if word == "-" {
        format!("`{of}`")
    } else {
        format!("the operator's `{word}`")
    }
}

/// Every record of `run`.
fn all(run: &Run) -> Result<Vec<Declined>, String> {
    let text = run.read_kept(DECLINED)?;
    (text.lines())
        .map(|line| {
            let path = run.dir.join(DECLINED);
            let unread = || format!("{}: a line of it can't be read", path.display());
            Declined::parse(line).ok_or_else(unread)
        })
        .collect()
}

/// The declined calls whose question still waits for the operator. An answer has the
/// session try again.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn open(run: &Run) -> Result<Vec<Declined>, String> {
    let declined = all(run)?;
    if declined.is_empty() {
        return Ok(declined);
    }
    let waiting = run.waiting()?;
    let mut open = Vec::new();
    for one in declined {
        let waits = waiting.iter().any(|row| row.reference == one.question);
        if waits && !is_answered(run, &one.question)? {
            open.push(one);
        }
    }
    Ok(open)
}

/// Take back, once in a run, what an earlier session asked about a declined call: this one
/// makes the call again.
///
/// # Errors
/// The question can't be settled: the next call tries again.
pub(super) fn begin(run: &Run) -> Result<(), String> {
    if run.exists(DECLINED) {
        return Ok(());
    }
    for row in run.waiting()? {
        let is_it = row.kind == WaitingKind::Question && is_declined(&row.why);
        if is_it && !is_answered(run, &row.reference)? {
            withdraw(run, &row, "the next session makes the call again")?;
        }
    }
    run.write(DECLINED, "")
}

/// A call that was declined, as its agent tells it.
pub(super) struct Call<'a> {
    /// The verb or the tool.
    pub name: &'a str,
    pub why: &'a str,
    /// The steps that can't go on without it.
    pub holds: &'a [String],
}

/// Keep that `call` was declined for the action `of`, and ask the operator. `line` is the
/// line of the inbox that it was about: its id, and the operator's words if it has any.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep(
    run: &Run,
    of: &str,
    line: Option<(&str, Option<&str>)>,
    call: &Call<'_>,
) -> Result<(), String> {
    let (word, words) = line.unwrap_or(("-", None));
    let asked = declined_call(call.name, &what(of, word));
    let question = ask_once(run, call.holds, &at_wall("approval", &asked)?)?;
    let cells = [
        &question,
        of,
        word,
        call.name,
        &one_line(call.why),
        &one_line(words.unwrap_or("-")),
    ];
    let line = cells.join("\t");
    let mut text = run.read_kept(DECLINED)?;
    if !text.lines().any(|had| had == line) {
        let _ = writeln!(text, "{line}");
        run.write(DECLINED, &text)?;
    }
    Ok(())
}

/// Take `escalate declined <call>: <why>` of `step`'s owner, whose text is `said`. The next
/// session asks the owner once more. Declined again, the step is given up.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn of_owner(run: &Run, step: &str, said: &str) -> Result<(), String> {
    let (named, why) = said.split_once(':').unwrap_or((said, "-"));
    // Its name alone may be public, and no argument.
    let name = named.split_whitespace().next().unwrap_or_default();
    let name = name.trim_matches('`');
    let name = if is_token(name) { name } else { "a-call" };
    let holds = [step.to_owned()];
    let of = format!("{step}:owner");
    let asked = declined_call(name, &what(&of, "-"));
    let asked = at_wall("approval", &asked)?;
    let waits = run.waiting()?.iter().any(|row| row.why == asked);
    if !waits && asked_before(run, step, is_declined)? > 0 {
        let why = one_line(why);
        tell(
            run,
            &format!("{step}: its owner's call `{name}` was declined again: {why}"),
        )?;
        return give_up_steps(run, &holds, "", &declined_again(name));
    }
    let call = Call {
        name,
        why,
        holds: &holds,
    };
    keep(run, &of, None, &call)
}

/// What the run's own hand-back says of each.
///
/// # Errors
/// As [`open`].
pub(super) fn told(run: &Run) -> Result<Vec<String>, String> {
    let told = open(run)?.into_iter().map(|one| {
        let (what, why, question) = (one.public(), &one.why, &one.question);
        let words = if one.words == "-" {
            String::new()
        } else {
            format!("; its words stay open and hold all the same: {}", one.words)
        };
        format!("declined {what}: {why}{words}; allow the call, then answer {question}")
    });
    Ok(told.collect())
}

/// The operator's words that no public place has, since the call for them was declined.
///
/// # Errors
/// As [`open`].
pub(super) fn binding(run: &Run) -> Result<Vec<String>, String> {
    let words = open(run)?.into_iter().map(|one| one.words);
    Ok(words.filter(|words| words != "-").collect())
}

/// What a brief says of them, but for a reviewer CLI, which acts on nothing.
///
/// # Errors
/// As [`open`].
pub(super) fn brief_part(run: &Run, is_panel: bool) -> Result<String, String> {
    let words = if is_panel { Vec::new() } else { binding(run)? };
    if words.is_empty() {
        return Ok(String::new());
    }
    let mut part = "\n**The operator's words that the epic doesn't show.** They bind you as its rules do. Put nothing of them into an issue, a pull request, a comment or a commit.\n\n".to_owned();
    for one in words {
        let _ = writeln!(part, "- \"{one}\"");
    }
    Ok(part)
}

#[cfg(test)]
mod tests {
    use super::{DECLINED, all};
    use crate::implement_epic_commands::Run;

    #[test]
    fn a_damaged_record_is_named() {
        let root = tempfile::tempdir().expect("a directory");
        let run = Run {
            dir: root.path().to_path_buf(),
        };
        assert_eq!(all(&run), Ok(Vec::new()));
        run.write(DECLINED, "q1\tinbox\tw1\trule\tno\tHold b\n")
            .expect("written");
        assert_eq!(all(&run).expect("read").len(), 1);
        run.write(DECLINED, "q1\tinbox\n").expect("written");
        assert!(all(&run).expect_err("damaged").contains(DECLINED));
    }
}
