//! The reviewer's word on what a repository demands (#9557).
//!
//! It says whether the owner's lists of demanded checks leave nothing out, and whether what the owner says of a
//! check that larch can't judge shows that it passed. Without it neither counts.

use super::{
    call::{CallId, Duty},
    checked::{about, before_headings, push},
    conversation::Launch,
    material::{Read, session},
    posted::public,
    record::Record,
    rounds::is_frontier,
    subject::{Digest, Revision, distinct, filled},
};
use crate::{
    implement_epic::{
        brief::shared_text,
        panel_answer::{CLOSE, Fault, OPEN, quoted},
    },
    redact_secrets,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

const CONFIRM: &str = include_str!("../../../../skills/shared/review/confirm.md");
/// Why nothing but a frontier reviewer's word is one.
const NOT_ITS_WORD: &str = "it isn't the word of a reviewer that may check";

/// What the owner says of one check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct OwnersWord {
    /// The check and the head it ran at.
    pub check: String,
    pub says: String,
    /// The directory of its record.
    pub record: String,
    /// The end of its output; `None` for a run by hand, of which larch saw nothing.
    #[serde(skip)]
    pub output: Option<Output>,
}

/// The end of what a check wrote, without secrets.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Output {
    /// The file with all of it.
    pub file: String,
    pub streams: Vec<Tail>,
}

/// The last lines of one stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tail {
    pub name: &'static str,
    /// So many lines come before them.
    pub left_out: u64,
    pub lines: Vec<String>,
}

/// One demanded check that didn't run, since the machine had no room and the repository
/// leaves it to CI then.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LeftToCi {
    /// The PR.
    pub of: String,
    /// The check and the head it is due at.
    pub check: String,
    /// The CI check that has to be green at the head that lands.
    pub by: String,
    pub why: String,
}

/// The demanded checks of a step at its heads, when none of them is missing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Demands {
    /// The lists by name, as the owner wrote them; `None` for one that isn't there.
    pub lists: Vec<(String, Option<String>)>,
    pub words: Vec<OwnersWord>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<LeftToCi>,
    /// For each repair that no round checks and that a listed check accounts for, the
    /// failed runs of it.
    pub repaired: Vec<String>,
    /// Where the PRs are.
    pub revisions: Vec<Revision>,
}

/// One reviewer's answer about some [`Demands`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmed {
    pub call: CallId,
    /// The [`Demands::digest`] of what it read.
    pub demands: Digest,
    pub revisions: Vec<Revision>,
    /// Whether the lists leave nothing out.
    pub lists: Opinion,
    /// One for each of the owner's words, in order.
    pub words: Vec<Opinion>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Opinion {
    pub holds: bool,
    /// What shows it, or what is missing.
    pub why: String,
}

impl AsRef<CallId> for Confirmed {
    fn as_ref(&self) -> &CallId {
        &self.call
    }
}

impl Record for Confirmed {
    const KIND: &'static str = "review-confirmed";
    const VERSION: u32 = 1;
    type Id = CallId;

    fn check(&self) -> Result<(), String> {
        if self.call.duty != Duty::Confirm {
            return Err(format!("{} confirms no checks", self.call));
        }
        self.call.check()?;
        if self.revisions.is_empty() {
            return Err("the confirmation is bound to no revision".to_owned());
        }
        distinct("a revision", self.revisions.iter().map(|it| &it.of))?;
        for (what, opinion) in self.opinions() {
            filled(&what, "reason", &opinion.why)?;
        }
        Ok(())
    }

    fn id(&self) -> CallId {
        self.call.clone()
    }
}

impl Confirmed {
    /// What it judged, each by its heading.
    fn opinions(&self) -> impl Iterator<Item = (String, &Opinion)> {
        let words = (1..).zip(&self.words);
        std::iter::once(("lists".to_owned(), &self.lists))
            .chain(words.map(|(number, word)| (format!("word {number}"), word)))
    }

    /// Whether it opens the gate for `demands`.
    ///
    /// # Errors
    /// Why it doesn't, for the step's owner.
    pub fn opens(&self, demands: &Demands) -> Result<(), String> {
        if !is_frontier(&self.call) {
            return Err(format!("{}: {NOT_ITS_WORD}", self.call));
        }
        if self.demands != demands.digest()?
            || self.revisions != demands.revisions
            || self.words.len() != demands.words.len()
        {
            return Err(
                "the lists of demanded checks, your words or the heads aren't those that the reviewer confirmed: its confirmation is due again"
                    .to_owned(),
            );
        }
        let refused: Vec<String> = (self.opinions())
            .filter(|(_, opinion)| !opinion.holds)
            .map(|(what, opinion)| format!("{what}: {}", opinion.why))
            .collect();
        if refused.is_empty() {
            Ok(())
        } else {
            let again = if self.words.iter().all(|word| word.holds) {
                ""
            } else {
                ". Run a check whose word fails again without `--once`, which only repeats the old run and its word, and vouch for the new run"
            };
            Err(format!(
                "the reviewer doesn't confirm the demanded checks: {}{again}",
                refused.join("; ")
            ))
        }
    }
}

impl Demands {
    /// The name of all of it. Another list, word, run or head has another one.
    ///
    /// # Errors
    /// It can't be written.
    pub fn digest(&self) -> Result<Digest, String> {
        let text = serde_json::to_string(self).map_err(|error| error.to_string())?;
        Ok(Digest::of(&text))
    }

    /// The files of a call launched as `launch`, without secrets. `refused` says why
    /// the last attempt's answer could not be read.
    #[must_use]
    pub fn files(&self, launch: &Launch, refused: Option<&str>) -> Vec<(String, String)> {
        let mut brief = format!("{}\n\n## Your session\n\n", shared_text(CONFIRM));
        let read = Read {
            goes_on: "You know its repository's rules from there. Read again those that apply to what changed since.",
            afresh: "Read the repository's rules in full before you judge.",
        };
        brief.push_str(&session(launch, &read, refused));
        let _ = write!(
            brief,
            "\n## Your answer\n\nEnd with your answer between the two marker lines, every heading once.\n\n```text\n{}```\n",
            self.form()
        );
        let mut files = vec![("brief.md".to_owned(), brief)];
        for (name, text) in &self.lists {
            let text = text.as_deref().unwrap_or("The owner wrote no such list.\n");
            files.push((name.clone(), text.to_owned()));
        }
        files.push(("revisions.md".to_owned(), self.heads()));
        files.push(("words.md".to_owned(), self.said()));
        let mut repaired = String::new();
        for it in &self.repaired {
            let _ = writeln!(repaired, "- {it}");
        }
        if repaired.is_empty() {
            repaired.push_str("No check accounts for such a repair.\n");
        }
        files.push(("repaired.md".to_owned(), repaired));
        files.push(("left-to-ci.md".to_owned(), self.left_to_ci()));
        for (_, text) in &mut files {
            let redacted = redact_secrets(text).text().to_owned();
            *text = redacted;
        }
        files
    }

    fn heads(&self) -> String {
        let lines = self.revisions.iter().map(|it| {
            format!(
                "- {}: {}, its change starts at {}\n",
                it.of, it.head, it.base
            )
        });
        lines.collect()
    }

    fn said(&self) -> String {
        let mut text = String::new();
        for (number, word) in (1..).zip(&self.words) {
            let _ = writeln!(
                text,
                "## word {number}. {}\n\nthe owner says: {}\n",
                word.check, word.says
            );
            let Some(output) = &word.output else {
                text.push_str("It was run by hand: larch saw nothing of it.\n\n");
                continue;
            };
            let _ = writeln!(text, "larch ran it. All of its output: {}\n", output.file);
            for it in &output.streams {
                let _ = writeln!(
                    text,
                    "the last {} lines of its {}, with {} left out before them:\n",
                    it.lines.len(),
                    it.name,
                    it.left_out
                );
                for line in &it.lines {
                    let _ = writeln!(text, "    {line}");
                }
                text.push('\n');
            }
        }
        if text.is_empty() {
            text.push_str("Nothing rests on the owner's word.\n");
        }
        text
    }

    fn left_to_ci(&self) -> String {
        let lines = self.left.iter().map(|it| {
            format!(
                "- {}: {}: it did not run. The CI check `{}` judges it: {}\n",
                it.of, it.check, it.by, it.why
            )
        });
        let text: String = lines.collect();
        if text.is_empty() {
            "No check is left to CI.\n".to_owned()
        } else {
            text
        }
    }

    fn form(&self) -> String {
        let heads: Vec<&str> = self.revisions.iter().map(|it| it.head.as_str()).collect();
        let mut text = format!(
            "{OPEN}\nheads: {}\n## lists. <holds or fails>: <what shows it, or which rule is left out>\n",
            heads.join(",")
        );
        for number in 1..=self.words.len() {
            let _ = writeln!(
                text,
                "## word {number}. <holds or fails>: <what shows it, or what is missing>"
            );
        }
        let _ = writeln!(text, "{CLOSE}");
        text
    }

    /// Read a reviewer's `answer` to `call`.
    ///
    /// # Errors
    /// The first fault, in words that can be told to the reviewer.
    pub fn read_answer(&self, call: &CallId, answer: &str) -> Result<Confirmed, Fault> {
        let lines = about(answer, &self.revisions)?;
        let mut opinions: Vec<Option<Opinion>> = vec![None; self.words.len() + 1];
        let mut last = None;
        for line in lines.iter().skip(1) {
            if line.starts_with("unread:") && last.is_none() {
                return Err(Fault::new(
                    "you could not read what you need to judge".to_owned(),
                ));
            }
            let Some(heading) = line.strip_prefix("## ") else {
                match last.and_then(|at: usize| opinions[at].as_mut()) {
                    Some(opinion) => push(&mut opinion.why, line),
                    None => before_headings(line)?,
                }
                continue;
            };
            let (at, opinion) = self
                .opinion(heading)
                .ok_or_else(|| Fault::new(format!("{} is no heading asked for", quoted(line))))?;
            if opinions[at].replace(opinion).is_some() {
                return Err(Fault::new(format!("{} is judged twice", quoted(line))));
            }
            last = Some(at);
        }
        let mut opinions = opinions.into_iter().collect::<Option<Vec<_>>>();
        for opinion in opinions.iter_mut().flatten() {
            opinion.why.truncate(opinion.why.trim_end().len());
        }
        let mut opinions = opinions.unwrap_or_default().into_iter();
        let lists = (opinions.next())
            .ok_or_else(|| Fault::new("a heading of the form is missing".to_owned()))?;
        let confirmed = Confirmed {
            call: call.clone(),
            demands: self.digest().map_err(Fault::new)?,
            revisions: self.revisions.clone(),
            lists,
            words: opinions.collect(),
        };
        public(&confirmed)
    }

    /// The place of a `heading` among the opinions, and what it says.
    fn opinion(&self, heading: &str) -> Option<(usize, Opinion)> {
        let (what, rest) = heading.split_once(". ")?;
        let at = match what.strip_prefix("word ") {
            None if what == "lists" => 0,
            None => return None,
            Some(number) => (1..=self.words.len()).find(|at| at.to_string() == number)?,
        };
        let (word, why) = rest.split_once(": ")?;
        let holds = match word {
            "holds" => true,
            "fails" => false,
            _ => return None,
        };
        Some((
            at,
            Opinion {
                holds,
                why: why.trim().to_owned(),
            },
        ))
    }
}
