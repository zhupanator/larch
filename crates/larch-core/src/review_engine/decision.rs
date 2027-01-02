//! What a judge decides, one line for each claim (#9990).
//!
//! Protocol 2's sorting and `/audit-epic-run`'s read an answer by the one reader here.

use std::collections::BTreeMap;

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
    let decides = |word: &str| Decision::ALL.iter().any(|known| known.words().0 == word);
    let words: Vec<&str> = (line.split(|it: char| !it.is_alphanumeric()))
        .filter(|it| !it.is_empty())
        .collect();
    line.contains('|')
        || words.iter().any(|it| is_name(it)) && words.iter().any(|it| decides(it))
        // In small letters such a word is mostly prose, unless the name has it.
        || (words.windows(2))
            .any(|it| ids.contains(&it[0]) && decides(&it[1].to_ascii_uppercase()))
}

/// Read a judge's whole answer: exactly one valid line for each of `ids`, in
/// their order, and between them no other. Blank lines are skipped, and so is
/// text [`around`] them.
///
/// # Errors
/// Every fault, `; `-separated. An answer with any fault decides nothing.
pub fn read_verdicts(ids: &[&str], subject: Subject, answer: &str) -> Result<Vec<Verdict>, String> {
    let mut faults = Vec::new();
    let mut given: BTreeMap<String, Verdict> = BTreeMap::new();
    for (number, line) in around(answer, ids, |line| verdict(line, subject).is_some()) {
        if line.trim().is_empty() {
            continue;
        }
        match verdict(line, subject) {
            None => faults.push(format!("line {number} is no `<id> | <decision> | <reason> | <evidence>` with a permitted pair")),
            Some(one) if !ids.contains(&one.id.as_str()) => {
                faults.push(format!("line {number} decides a claim it was not given"));
            }
            Some(one) if given.contains_key(&one.id) => {
                faults.push(format!("{} is decided twice", one.id));
            }
            Some(one) => {
                given.insert(one.id.clone(), one);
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
