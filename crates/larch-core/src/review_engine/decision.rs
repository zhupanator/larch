//! What a judge decides, one line for each claim (#9990).
//!
//! Protocol 2's sorting, `/audit-epic-run`'s and the review engine's read an
//! answer by the one reader here. Only the engine's judge may also say that a
//! claim is the same defect as another one (#9553).

use super::subject::ClaimId;
use std::collections::{BTreeMap, BTreeSet};

/// Which decisions a judge may give.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Subject {
    /// The new findings of a change.
    Change,
    /// Claims about existing code: no `requirement`, and nothing to file.
    Existing,
}

/// Where a claim goes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Route {
    Keep,
    File,
    Discard,
}

/// A permitted decision and reason, as the judge writes the pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    KeepRequirement,
    KeepHarm,
    KeepOrdinary,
    FileOlder,
    DiscardFalse,
    DiscardOlder,
    DiscardMinor,
}

impl Decision {
    pub const ALL: [Self; 7] = [
        Self::KeepRequirement,
        Self::KeepHarm,
        Self::KeepOrdinary,
        Self::FileOlder,
        Self::DiscardFalse,
        Self::DiscardOlder,
        Self::DiscardMinor,
    ];

    /// The two words of the answer's line.
    #[must_use]
    pub const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::KeepRequirement => ("KEEP", "requirement"),
            Self::KeepHarm => ("KEEP", "harm"),
            Self::KeepOrdinary => ("KEEP", "ordinary"),
            Self::FileOlder => ("FILE", "older"),
            Self::DiscardFalse => ("DISCARD", "false"),
            Self::DiscardOlder => ("DISCARD", "older"),
            Self::DiscardMinor => ("DISCARD", "minor"),
        }
    }

    #[must_use]
    pub const fn route(self) -> Route {
        match self {
            Self::KeepRequirement | Self::KeepHarm | Self::KeepOrdinary => Route::Keep,
            Self::FileOlder => Route::File,
            Self::DiscardFalse | Self::DiscardOlder | Self::DiscardMinor => Route::Discard,
        }
    }

    const fn allowed(self, subject: Subject) -> bool {
        match subject {
            Subject::Change => true,
            Subject::Existing => matches!(
                self,
                Self::KeepHarm | Self::KeepOrdinary | Self::DiscardFalse | Self::DiscardMinor
            ),
        }
    }
}

/// The judge's line for one claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict {
    pub id: String,
    pub decision: Decision,
    pub evidence: String,
}

impl Verdict {
    /// The line as the judge gives it.
    #[must_use]
    pub fn line(&self) -> String {
        let (decision, reason) = self.decision.words();
        format!("{} | {decision} | {reason} | {}", self.id, self.evidence)
    }
}

/// The four cells of a line.
fn cells(line: &str) -> Option<[&str; 4]> {
    let cells: Vec<&str> = line.splitn(4, '|').map(str::trim).collect();
    cells.try_into().ok()
}

/// One line of an answer.
fn verdict(line: &str, subject: Subject) -> Option<Verdict> {
    let [id, decision, reason, evidence] = cells(line)?;
    let decision = Decision::ALL
        .into_iter()
        .find(|known| known.words() == (decision, reason) && known.allowed(subject))?;
    (!evidence.is_empty()).then(|| Verdict {
        id: id.to_owned(),
        decision,
        evidence: evidence.to_owned(),
    })
}

/// Read a judge's whole answer: exactly one valid line for each of `ids`, in
/// their order, and between them no other. Blank lines are skipped, and so is
/// text [`around`] them.
///
/// # Errors
/// Every fault, `; `-separated. An answer with any fault decides nothing.
pub fn read_verdicts(ids: &[&str], subject: Subject, answer: &str) -> Result<Vec<Verdict>, String> {
    read(ids, answer, |line| verdict(line, subject), PAIR)
}

const PAIR: &str = "`<id> | <decision> | <reason> | <evidence>` with a permitted pair";

/// A line that says a claim is the same defect as another one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Twin {
    pub id: String,
    /// The claim that holds the decision.
    pub of: String,
    pub why: String,
}

/// One line of an answer that may name duplicates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Line {
    Decided(Verdict),
    Same(Twin),
    /// `false` with no evidence that is there: the claim stays undecided.
    Open(ClaimId),
}

/// The word of a line that names a duplicate.
const SAME: &str = "SAME";

fn same(line: &str) -> Option<Twin> {
    let [id, word, of, why] = cells(line)?;
    (word == SAME && !why.is_empty()).then(|| Twin {
        id: id.to_owned(),
        of: of.to_owned(),
        why: why.to_owned(),
    })
}

/// The lines of an answer without the marks of a code block around it or around
/// each line: the brief shows the form so, and some judges copy it.
fn bare(answer: &str) -> String {
    let lines = answer.lines().map(str::trim);
    lines
        .map(|line| {
            if line.starts_with("```") {
                return "";
            }
            let inner = line.strip_prefix('`').and_then(|it| it.strip_suffix('`'));
            inner.unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The lines of `answer` from its first row to its last one, each with its
/// number, and those around them that could be a row or speak of a decision.
/// What else a judge writes before or behind its rows costs no second call: it
/// decides nothing, and stays in the reply on disk.
fn around<'a>(
    answer: &'a str,
    ids: &[&str],
    is_row: impl Fn(&str) -> bool,
) -> Vec<(usize, &'a str)> {
    let lines: Vec<(usize, &str)> = (1..).zip(answer.lines()).collect();
    let rows = || lines.iter().filter(|(_, line)| is_row(line));
    let (first, last) = (rows().next(), rows().next_back());
    let (Some(&(first, _)), Some(&(last, _))) = (first, last) else {
        return lines;
    };
    lines
        .into_iter()
        .filter(|(number, line)| (first..=last).contains(number) || may_decide(line, ids))
        .collect()
}

/// Whether a line that is no row could be meant as one: it has a cell, or a
/// claim's name with the word of a decision, which in small letters follows it.
fn may_decide(line: &str, ids: &[&str]) -> bool {
    let is_name = |word: &str| {
        let number = word.strip_prefix('B').unwrap_or_default();
        ids.contains(&word) || !number.is_empty() && number.bytes().all(|it| it.is_ascii_digit())
    };
    let decides =
        |word: &str| word == SAME || Decision::ALL.iter().any(|known| known.words().0 == word);
    let words: Vec<&str> = (line.split(|it: char| !it.is_alphanumeric()))
        .filter(|it| !it.is_empty())
        .collect();
    line.contains('|')
        || words.iter().any(|it| is_name(it)) && words.iter().any(|it| decides(it))
        // In small letters such a word is mostly prose, unless the name has it.
        || (words.windows(2))
            .any(|it| ids.contains(&it[0]) && decides(&it[1].to_ascii_uppercase()))
}

/// Read an answer about the new claims of a change that may name duplicates: one
/// line for each of `ids`, in their order. Each `SAME` names a claim of the
/// same answer that holds a decision.
///
/// # Errors
/// As [`read_verdicts`].
pub fn read_lines(ids: &[&str], answer: &str) -> Result<Vec<Line>, String> {
    let lines = read(
        ids,
        &bare(answer),
        |line| {
            (same(line).map(Line::Same))
                .or_else(|| verdict(line, Subject::Change).map(Line::Decided))
        },
        "`<id> | <decision> | <reason> | <evidence>` with a permitted pair, and no `<id> | SAME | <id> | <reason>`",
    )?;
    let holders: BTreeSet<&str> = (lines.iter())
        .filter_map(|line| match line {
            Line::Decided(verdict) => Some(verdict.id.as_str()),
            Line::Same(_) | Line::Open(_) => None,
        })
        .collect();
    let faults: Vec<String> = (lines.iter())
        .filter_map(|line| match line {
            Line::Same(twin) if !holders.contains(twin.of.as_str()) => Some(format!(
                "{} is the SAME as a claim that holds no decision in this answer",
                twin.id
            )),
            Line::Same(_) | Line::Decided(_) | Line::Open(_) => None,
        })
        .collect();
    if faults.is_empty() {
        Ok(lines)
    } else {
        Err(faults.join("; "))
    }
}

/// Read an answer that only names duplicates among `ids`: a `SAME` line for each
/// claim that another one holds, or the line `none`. Text [`around`] them is
/// skipped.
///
/// # Errors
/// Every fault, `; `-separated.
pub fn read_twins(ids: &[&str], answer: &str) -> Result<Vec<Twin>, String> {
    let answer = bare(answer);
    let is_row = |line: &str| line == "none" || same(line).is_some();
    let given: Vec<&str> = (around(&answer, ids, is_row).into_iter())
        .map(|(_, line)| line)
        .filter(|line| !line.is_empty())
        .collect();
    if given == ["none"] {
        return Ok(Vec::new());
    }
    if given.is_empty() {
        return Err("it has no `SAME` line and no line `none`".to_owned());
    }
    let mut faults = Vec::new();
    let mut twins: Vec<Twin> = Vec::new();
    for (number, line) in (1..).zip(given) {
        match same(line) {
            None => faults.push(format!(
                "line {number} is no `<id> | SAME | <id> | <reason>`"
            )),
            Some(twin) if !ids.contains(&twin.id.as_str()) || !ids.contains(&twin.of.as_str()) => {
                faults.push(format!("line {number} names a claim it was not given"));
            }
            Some(twin) if twins.iter().any(|it| it.id == twin.id) => {
                faults.push(format!("{} is named twice", twin.id));
            }
            Some(twin) => twins.push(twin),
        }
    }
    for twin in &twins {
        if twin.of == twin.id || twins.iter().any(|it| it.id == twin.of) {
            faults.push(format!(
                "{} is the SAME as a claim that is itself the SAME as one",
                twin.id
            ));
        }
    }
    if faults.is_empty() {
        Ok(twins)
    } else {
        Err(faults.join("; "))
    }
}

/// What one line of an answer is about.
trait About {
    fn id(&self) -> &str;
}

impl About for Verdict {
    fn id(&self) -> &str {
        &self.id
    }
}

impl About for Line {
    fn id(&self) -> &str {
        match self {
            Self::Decided(verdict) => &verdict.id,
            Self::Same(twin) => &twin.id,
            Self::Open(claim) => claim.as_str(),
        }
    }
}

/// Exactly one line that `parse` takes for each of `ids`, in their order, text
/// [`around`] them skipped.
fn read<T: About>(
    ids: &[&str],
    answer: &str,
    parse: impl Fn(&str) -> Option<T>,
    form: &str,
) -> Result<Vec<T>, String> {
    let mut faults = Vec::new();
    let mut given: BTreeMap<String, T> = BTreeMap::new();
    for (number, line) in around(answer, ids, |line| parse(line).is_some()) {
        if line.trim().is_empty() {
            continue;
        }
        match parse(line) {
            None => faults.push(format!("line {number} is no {form}")),
            Some(one) if !ids.contains(&one.id()) => {
                faults.push(format!("line {number} decides a claim it was not given"));
            }
            Some(one) if given.contains_key(one.id()) => {
                faults.push(format!("{} is decided twice", one.id()));
            }
            Some(one) => {
                given.insert(one.id().to_owned(), one);
            }
        }
    }
    let mut lines = Vec::new();
    for id in ids {
        match given.remove(*id) {
            Some(line) => lines.push(line),
            None => faults.push(format!("{id} is not decided")),
        }
    }
    if faults.is_empty() {
        Ok(lines)
    } else {
        Err(faults.join("; "))
    }
}
