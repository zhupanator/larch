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
        panel_answer::{CLOSE, Fault, OPEN, between_markers, quoted},
    },
    redact_secrets,
    text::balanced_fence_line_indices,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Where a call that is asked for more has the files of this question.
const BESIDE: &str = "demanded";
/// The file, of those that such a call read, that has the digest of what it was asked.
pub const ASKED: &str = "demanded/digest";
/// How the first heading of the answer begins.
const LISTS: &str = "## lists. ";

const CONFIRM: &str = include_str!("../../../../skills/shared/review/confirm.md");
/// Why nothing but a frontier reviewer's word is one.
const NOT_ITS_WORD: &str = "it isn't the word of a reviewer that may check";

/// What the owner says of one check.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OwnersWord {
    /// The check and the head it ran at.
    pub check: String,
    pub says: String,
    /// The run that it is of: its name in the step's checks, whose directory can move, and
    /// when it began.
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
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Demands {
    /// The lists by name, as the owner wrote them; `None` for one that isn't there.
    pub lists: Vec<(String, Option<String>)>,
    pub words: Vec<OwnersWord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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

/// What `answer` says without the part that [`Demands::join`] asked for, if it did: who
/// wasn't asked for more can't have added it.
#[must_use]
pub fn own(demands: Option<&Demands>, answer: &str) -> String {
    let parted = demands.and_then(|_| split(answer));
    parted.map_or_else(|| answer.to_owned(), |(own, _)| own)
}

/// Part the `answer` of a call that was asked for more by [`Demands::join`]: its own, and
/// the one about the demanded checks, which has the same heads. `None` where it has none.
#[must_use]
pub fn split(answer: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = answer.lines().collect();
    let inner = between_markers(answer).ok()?;
    let heads = inner.first()?;
    let close = lines.iter().rposition(|line| line.trim_end() == CLOSE)?;
    let open = (lines[..close].iter()).rposition(|line| line.trim_end() == OPEN)?;
    let within = &lines[open..close];
    let fenced = balanced_fence_line_indices(within);
    let is_lists = |at: &usize| within[*at].starts_with(LISTS) && !fenced.contains(at);
    let at = open + (0..within.len()).find(is_lists)?;
    Some((
        format!(
            "{}\n{}\n",
            lines[..at].join("\n"),
            lines[close..].join("\n")
        ),
        format!(
            "{OPEN}\n{heads}\n{}\n{CLOSE}\n",
            lines[at..close].join("\n")
        ),
    ))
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
        // A search or a check may have been asked for it too.
        if !matches!(self.call.duty, Duty::Confirm | Duty::Search | Duty::Check) {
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
        Ok(Digest::of(&self.text()?))
    }

    /// The text that [`Self::digest`] is of.
    ///
    /// # Errors
    /// They can't be written.
    pub fn text(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| error.to_string())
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
        files.extend(self.texts());
        for (_, text) in &mut files {
            let redacted = redact_secrets(text).text().to_owned();
            *text = redacted;
        }
        files
    }

    /// What the reviewer reads beside its brief.
    fn texts(&self) -> Vec<(String, String)> {
        let mut files = Vec::new();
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
        files
    }

    /// Ask a call that has the files `files`, its brief first, for this too, at the end
    /// of its answer. It saves a call of its own.
    pub fn join(&self, files: &mut Vec<(String, String)>) {
        let Some((_, brief)) = files.first_mut() else {
            return;
        };
        let _ = write!(
            brief,
            "\n## One more question\n\nIt is apart from the work above, and nothing of it changes that work. `{BESIDE}/brief.md` beside this brief asks what a repository demands to be run for this change. Do your work above first. Then read that file with those beside it, and add its headings to the end of the same answer, after everything else and before the closing marker line:\n\n```text\n{}```\n\nWhere you can't judge it, leave these headings out: you are asked again later.\n",
            self.headings()
        );
        let mut own = vec![(
            "brief.md".to_owned(),
            shared_text(CONFIRM).trim_end().to_owned() + "\n",
        )];
        own.extend(self.texts());
        for (name, text) in own {
            let text = redact_secrets(&text).text().to_owned();
            files.push((format!("{BESIDE}/{name}"), text));
        }
        // What the answer is about, for whoever reads it later.
        if let Ok(digest) = self.digest() {
            files.push((ASKED.to_owned(), digest.as_str().to_owned()));
        }
    }

    /// Read what `answer` to `call`, one asked for more by [`Self::join`], says of this.
    /// `None` where it says nothing that can be read: then it is asked by itself.
    #[must_use]
    pub fn read_joined(&self, call: &CallId, answer: &str) -> Option<Confirmed> {
        self.read_answer(call, &split(answer)?.1).ok()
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
        format!(
            "{OPEN}\nheads: {}\n{}{CLOSE}\n",
            heads.join(","),
            self.headings()
        )
    }

    fn headings(&self) -> String {
        let mut text =
            format!("{LISTS}<holds or fails>: <what shows it, or which rule is left out>\n");
        for number in 1..=self.words.len() {
            let _ = writeln!(
                text,
                "## word {number}. <holds or fails>: <what shows it, or what is missing>"
            );
        }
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
        let fenced = balanced_fence_line_indices(&lines);
        for (at, line) in lines.iter().enumerate().skip(1) {
            if line.starts_with("unread:") && last.is_none() {
                return Err(Fault::new(
                    "you could not read what you need to judge".to_owned(),
                ));
            }
            let heading = line.strip_prefix("## ").filter(|_| !fenced.contains(&at));
            let Some(heading) = heading else {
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
