//! What the host, or a person, declined (#10699).
//!
//! A declined call stops only what needs it. The loop keeps the action that it was for, and
//! the operator is asked at the wall `approval`. While that question waits, the session
//! gives the action to nobody again. The next session takes the question back and gives the
//! action once more, since the permission may have changed. Declined again, the question
//! stays until the operator answers it.
//!
//! The operator's words whose action was declined hold all the same: every brief has them
//! from the loop's own record, which nothing public shows.

use super::{
    Run,
    deciding_alone::{give_up_steps, tell, withdraw},
    granting::read_ledger,
    recovering::{is_answered, loop_of},
    session_command::QUESTION,
    waitlist::add_row,
    write_atomic,
};
use larch_core::implement_epic::{
    deciding::{at_wall, declined_again, declined_call, is_declined},
    handback::recording::digest,
    is_token,
    requests::Request,
    table::{WaitingKind, one_line},
};
use std::{fmt::Write as _, fs, path::PathBuf};

/// The loop's file of them, or that of a run without a loop: a line for each
/// [`Declined`], its cells in the order of the fields.
pub(super) const DECLINED: &str = "declined.tsv";
/// The session that took back what an earlier one had asked.
const BEGUN: &str = "declined-begun";
/// In place of the question that was taken back, since its session ended.
const BACK: &str = "back";
/// What of an action's key behind this is of one run, and doesn't make it another action.
pub(super) const OF_RUN: &str = " @run ";
const CELLS: usize = 8;

/// What a call was for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Of {
    /// What makes it the same in every session.
    pub about: String,
    /// The action's name, which may be public.
    pub name: String,
    /// The action's key, which has all that it said.
    pub key: String,
}

impl Of {
    /// The action `key`, `<kind> <name> <rest>`.
    pub(super) fn act(key: &str) -> Self {
        let about: Vec<&str> = key.split(' ').take(2).collect();
        Self {
            about: about.join(" "),
            name: about.get(1).copied().unwrap_or_default().to_owned(),
            key: key.to_owned(),
        }
    }

    /// The action `key`, which sets an agent of `whom` to work.
    pub(super) fn agent(key: &str, whom: &str) -> Self {
        Self {
            about: agent_of(whom),
            ..Self::act(key)
        }
    }
}

const AGENT: &str = "agent ";
const OWNER: &str = "owner ";

fn agent_of(whom: &str) -> String {
    format!("{AGENT}{whom}")
}

/// What of an action's key another run gives it too.
fn lasting(key: &str) -> &str {
    key.split_once(OF_RUN).map_or(key, |(key, _)| key)
}

/// A call that was declined.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Declined {
    /// The question that asks the operator, or [`BACK`].
    question: String,
    pub of: Of,
    /// The line of the inbox that the action was about, or `-`.
    pub word: String,
    call: String,
    why: String,
    /// The operator's words in that line, or `-`.
    words: String,
}

impl Declined {
    fn parse(line: &str) -> Option<Self> {
        let cells = line.split('\t').map(str::to_owned).collect::<Vec<_>>();
        let cells: [String; CELLS] = cells.try_into().ok()?;
        let [question, about, name, key, word, call, why, words] = cells;
        Some(Self {
            question,
            of: Of { about, name, key },
            word,
            call,
            why,
            words,
        })
    }

    fn line(&self) -> String {
        let cells: [&str; CELLS] = [
            &self.question,
            &self.of.about,
            &self.of.name,
            &self.of.key,
            &self.word,
            &self.call,
            &self.why,
            &self.words,
        ];
        cells.join("\t")
    }

    /// What it was for, in words that may be public.
    fn what(&self) -> String {
        what(&self.of, &self.word)
    }

    /// What of it may be public.
    pub(super) fn public(&self) -> String {
        format!("`{}` for {}", self.call, self.what())
    }

    /// Whether the action with the key `key` isn't given for it. A line of the inbox
    /// keeps back nothing but itself.
    pub(super) fn bars(&self, key: &str) -> bool {
        self.word == "-" && (self.of.key == key || self.of.key == lasting(key))
    }

    /// Whether it set an agent of `whom` to work.
    pub(super) fn is_agent_of(&self, whom: &str) -> bool {
        self.of.about == agent_of(whom)
    }

    /// Whether `other` is the same call for the same.
    fn is_same(&self, other: &Self) -> bool {
        let whole = self.word != "-"
            || [AGENT, OWNER]
                .iter()
                .any(|of| self.of.about.starts_with(of));
        self.of.about == other.of.about
            && self.word == other.word
            && self.call == other.call
            && (whole || lasting(&self.of.key) == lasting(&other.of.key))
    }

    /// Whether another run can have the same action: the number of a request, or of a job,
    /// is the run's own.
    fn outlives_its_run(&self) -> bool {
        let name = &self.of.name;
        // A question's number is the epic's.
        let of_job = name.contains(':') && !name.starts_with(QUESTION);
        let is_numbered = of_job || Request::named(name).is_some();
        self.word != "-" || self.of.about.starts_with(AGENT) || !is_numbered
    }
}

fn what(of: &Of, word: &str) -> String {
    if word == "-" {
        format!("`{}`", of.name)
    } else {
        format!("the operator's `{word}`")
    }
}

fn home(run: &Run) -> PathBuf {
    loop_of(run).unwrap_or_else(|| run.dir.clone())
}

/// Every record of the loop of `run`.
fn all(run: &Run) -> Result<Vec<Declined>, String> {
    let path = home(run).join(DECLINED);
    (read_ledger(&path)?.lines())
        .map(|line| {
            let unread = || format!("{}: a line of it can't be read", path.display());
            Declined::parse(line).ok_or_else(unread)
        })
        .collect()
}

fn save(run: &Run, all: &[Declined]) -> Result<(), String> {
    let mut text = String::new();
    for one in all {
        let _ = writeln!(text, "{}", one.line());
    }
    write_atomic(&home(run).join(DECLINED), &text)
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

/// Take back, once in a session, what an earlier one asked about a declined call: this one
/// makes the call again. What was declined in two sessions stays asked.
///
/// # Errors
/// The question can't be settled: the next call tries again.
pub(super) fn begin(run: &Run) -> Result<(), String> {
    let begun = home(run).join(BEGUN);
    let own = format!("{}\n", run.session().1);
    if read_ledger(&begun)? == own {
        return Ok(());
    }
    let mut all = all(run)?;
    for row in run.waiting()? {
        let is_it = row.kind == WaitingKind::Question && is_declined(&row.why);
        if !is_it || is_answered(run, &row.reference)? {
            continue;
        }
        let asks = |one: &Declined| one.question == row.reference;
        let twice = all.iter().filter(|one| asks(one)).any(|one| {
            let before = |other: &Declined| other.question == BACK && other.is_same(one);
            one.outlives_its_run() && all.iter().any(before)
        });
        for one in all.iter_mut().filter(|one| asks(one)) {
            if twice {
                one.of.key = lasting(&one.of.key).to_owned();
            } else {
                BACK.clone_into(&mut one.question);
            }
        }
        // First: a stop in between withdraws the question without a record.
        save(run, &all)?;
        if !twice {
            withdraw(run, &row, "the next session makes the call again")?;
        }
    }
    write_atomic(&begun, &own)
}

/// Take back the question about the action `name`, which this session tries itself once
/// more, for `why`. Its records, for [`ask_again`].
///
/// # Errors
/// As [`open`], and when the question can't be settled.
pub(super) fn take_back(run: &Run, name: &str, why: &str) -> Result<Vec<Declined>, String> {
    let mut taken = open(run)?;
    taken.retain(|one| one.of.name == name);
    for row in run.waiting()? {
        if taken.iter().any(|one| one.question == row.reference) {
            withdraw(run, &row, why)?;
        }
    }
    Ok(taken)
}

/// Ask again what [`take_back`] gave.
///
/// # Errors
/// As [`keep`].
pub(super) fn ask_again(run: &Run, taken: Vec<Declined>) -> Result<(), String> {
    for one in taken {
        let call = Call {
            name: &one.call,
            why: &one.why,
            holds: &[],
        };
        keep(run, one.of, None, &call)?;
    }
    Ok(())
}

/// A call that was declined, as its agent tells it.
pub(super) struct Call<'a> {
    /// The verb or the tool.
    pub name: &'a str,
    pub why: &'a str,
    /// The steps that can't go on without it.
    pub holds: &'a [String],
}

/// Keep that `call` was declined for `of`, and ask the operator. `line` is the line of the
/// inbox that it was about: its id, and the operator's words if it has any.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep(
    run: &Run,
    of: Of,
    line: Option<(&str, Option<&str>)>,
    call: &Call<'_>,
) -> Result<(), String> {
    let (word, words) = line.unwrap_or(("-", None));
    let asked = at_wall("approval", &declined_call(call.name, &what(&of, word)))?;
    // One that the operator has answered asks nothing any more.
    let mut question = None;
    for row in run.waiting()? {
        if row.why == asked && row.holds == call.holds && !is_answered(run, &row.reference)? {
            question = Some(row.reference);
            break;
        }
    }
    let question = match question {
        Some(question) => question,
        None => add_row(run, WaitingKind::Question, "", call.holds, &asked)?.reference,
    };
    let one = Declined {
        question,
        of,
        word: word.to_owned(),
        call: call.name.to_owned(),
        why: one_line(call.why),
        words: one_line(words.unwrap_or("-")),
    };
    let mut all = all(run)?;
    if !all.contains(&one) {
        all.push(one);
        save(run, &all)?;
    }
    Ok(())
}

/// What the line of an owner's recording begins with that says which call was declined.
pub(super) const SAID: &str = "escalate declined ";

/// The call that `said` names, and why it was declined. A call can have colons of its own:
/// its end is the colon before a blank, or the one behind the last backtick: a reason that
/// has one too makes another call of it at most, which is asked about anew.
pub(super) fn named_and_why(said: &str) -> (&str, &str) {
    let said = said.trim();
    let quoted = said.strip_prefix('`').and_then(|it| it.rsplit_once("`:"));
    if let Some((named, why)) = quoted {
        return (named, why.trim());
    }
    let (named, why) = said.split_once(": ").unwrap_or((said, "-"));
    let inner = (named.strip_prefix('`')).and_then(|it| it.strip_suffix('`'));
    (inner.unwrap_or(named), why.trim())
}

/// Take `escalate declined <call>: <why>` of `step`'s owner, whose text is `said`. The next
/// session asks the owner once more. The same call declined again, the step is given up. One
/// hand-back, whose digest the record has, counts once, however often it is taken.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn of_owner(run: &Run, step: &str, said: &str) -> Result<(), String> {
    let (named, why) = named_and_why(said);
    // Its name alone may be public, and no argument.
    let name = named.split_whitespace().next().unwrap_or_default();
    let name = name.trim_matches('`');
    let name = if is_token(name) { name } else { "a-call" };
    let holds = [step.to_owned()];
    let handback = run.dir.join("steps").join(step).join("handback.md");
    let handback = fs::read(&handback).map_err(|why| format!("{}: {why}", handback.display()))?;
    let of = Of::act(&format!("{OWNER}{step}:owner {}", digest(&handback)));
    // The whole call makes it the same one. It may not be public, so its digest stands for it.
    let whole = digest(named.as_bytes());
    let of = Of {
        about: format!("{} {whole}", of.about),
        ..of
    };
    let mut same = all(run)?;
    same.retain(|one| one.of.about == of.about);
    if same.iter().any(|one| one.of.key == of.key) {
        return Ok(());
    }
    if same.iter().any(|one| one.question == BACK) {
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
    keep(run, of, None, &call)
}

/// The owner of `step` handed back with no declined call: what it was asked to call once
/// more went through, and a later decline of it is a first one.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn went_through(run: &Run, step: &str) -> Result<(), String> {
    let mut all = all(run)?;
    let had = all.len();
    let own = format!("{OWNER}{step}:owner ");
    all.retain(|one| one.question != BACK || !one.of.about.starts_with(&own));
    if all.len() == had {
        return Ok(());
    }
    save(run, &all)
}

/// The lines of the inbox whose action was declined. An answer among them didn't come too
/// late for the session: it has seen it.
///
/// # Errors
/// As [`open`].
pub(super) fn seen(run: &Run) -> Result<Vec<String>, String> {
    Ok(open(run)?.into_iter().map(|one| one.word).collect())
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
fn binding(run: &Run) -> Result<Vec<String>, String> {
    let words = open(run)?.into_iter().map(|one| one.words);
    Ok(words.filter(|words| words != "-").collect())
}

/// The lines that tell them to an agent in its turn.
///
/// # Errors
/// As [`open`].
pub(super) fn notes(run: &Run) -> Result<Vec<String>, String> {
    let note = |words| {
        format!("note the operator's words bind you, and nothing public may have them: {words}")
    };
    Ok(binding(run)?.into_iter().map(note).collect())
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
    use super::{DECLINED, Declined, Of, all, lasting};
    use crate::implement_epic_commands::Run;

    const LINE: &str = "q1\tjudge inbox\tinbox\tjudge inbox x\tw1\trule\tno\tHold b";

    #[test]
    fn a_damaged_record_is_named() {
        let root = tempfile::tempdir().expect("a directory");
        let run = Run {
            dir: root.path().to_path_buf(),
        };
        assert_eq!(all(&run), Ok(Vec::new()));
        run.write(DECLINED, &format!("{LINE}\n")).expect("written");
        assert_eq!(all(&run).expect("read").len(), 1);
        run.write(DECLINED, "q1\tinbox\n").expect("written");
        assert!(all(&run).expect_err("damaged").contains(DECLINED));
    }

    /// Another action of the same name is no declined one.
    #[test]
    fn a_record_bars_its_own_action_alone() {
        let mut one = Declined::parse(LINE).expect("a record");
        assert_eq!(one.line(), LINE);
        assert!(!one.bars("judge inbox x"), "a word bars itself alone");
        "-".clone_into(&mut one.word);
        one.of = Of::act("stop a.1 -");
        assert!(one.bars("stop a.1 -"));
        assert!(!one.bars("judge a.1 lines") && !one.bars("stop a.2 -"));
        assert!(!one.outlives_its_run());
        one.of = Of::agent("start a.1 -", "a");
        assert!(one.outlives_its_run() && one.is_agent_of("a"));
        // Another run's count is no other action, and another reason is.
        one.of = Of::act("record checkpoint one @run 1");
        assert!(!one.bars("record checkpoint one @run 2") && one.outlives_its_run());
        one.of.key = lasting(&one.of.key).to_owned();
        assert!(one.bars("record checkpoint one @run 2"));
        assert!(!one.bars("record checkpoint two @run 2"));
        one.of = Of::act("judge question:q1 x");
        assert!(one.outlives_its_run());
        one.of = Of::act("judge a:land-1 -");
        assert!(!one.outlives_its_run());
    }
}
