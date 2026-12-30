//! What a step's own files show of its last reading, for a merge no review
//! agreed to (#10275).

use super::super::{
    agreement,
    checks::{Files, checked_round},
    inputs,
    rounds::{after_of, is_check},
};
use super::{
    Decision, Local, Step, UsageRow, answers, findings, list_round, reviewer_file, reviewer_round,
};
use std::collections::BTreeSet;

/// What a step's trusted files show of its review, whether or not it agreed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LastReading {
    /// The head of each PR that a review or check read last, whole and
    /// uncontradicted. A PR a round had only as merged was not read in it.
    pub heads: Vec<Option<String>>,
    /// The blocking findings, answered or not, that no check closed, as
    /// `<round>.<number>`, with `-decided` where the owner decided one. For a
    /// round with no list, or a check that doesn't hold, `round-<n>` too, and
    /// its reviewers' own, `<round>.<reviewer>.<number>`.
    pub open: Vec<String>,
}

/// Read what `step`'s files show of its last reading (#10275).
///
/// It is no verdict: whatever is in doubt counts as not read, or as open.
/// `reserved` gives the PRs, in order, that a round was reserved for, or none.
#[must_use]
pub fn last_reading(step: &Step<'_>, reserved: impl Fn(u32) -> Vec<String>) -> LastReading {
    LastReading {
        heads: last_heads(step, &reserved),
        open: left_open(step.files),
    }
}

fn last_heads(step: &Step<'_>, reserved: &impl Fn(u32) -> Vec<String>) -> Vec<Option<String>> {
    let mut heads = vec![None; step.prs.len()];
    let names: Vec<String> = step.files.keys().cloned().collect();
    let (Ok(rows), Ok(())) = (step.rows(), Local::call_made(step, &names)) else {
        return heads;
    };
    let mut rounds: Vec<u32> = names
        .iter()
        .filter_map(|name| reviewer_round(name).or_else(|| list_round(name)))
        .collect();
    rounds.sort_unstable();
    rounds.dedup();
    for round in rounds.into_iter().rev() {
        let Some((prs, read)) = read_whole(step, &rows, round, reserved(round)) else {
            continue;
        };
        for (pr, read) in prs.iter().zip(read).filter(|(_, read)| read != "-") {
            if let Some(at) = step.prs.iter().position(|own| own == pr) {
                heads[at].get_or_insert(read);
            }
        }
    }
    heads
}

/// The PRs of `round` and the head it read of each, when its answers are
/// answers, agree, and read the whole change.
fn read_whole(
    step: &Step<'_>,
    rows: &[UsageRow],
    round: u32,
    reserved: Vec<String>,
) -> Option<(Vec<String>, Vec<String>)> {
    let record = inputs::of_round(step.files, round).ok()?;
    if !agreement::whole(step, record.as_ref()) {
        return None;
    }
    let prs = match record {
        Some(record) => record.references(),
        None if reserved.is_empty() => step.prs.to_vec(),
        None => reserved,
    };
    let mut files = step.files.clone();
    files.retain(|name, text| match (reviewer_file(name), list_round(name)) {
        (Some((of, reviewer)), _) => {
            of == round && (is_check(text) || agreement::held_answer(of, reviewer, text).is_ok())
        }
        (None, Some(of)) => of == round,
        _ => true,
    });
    if answers(&files, round).any(|(_, text)| is_check(text) || after_of(text).is_some()) {
        checked_round(round, step.files)?;
    }
    let (_, _, heads) = Local::read_heads(&files, rows, 0, prs.len()).ok()?;
    inputs::read_in(&files, round, &prs).ok()?;
    Some((prs, heads))
}

/// [`LastReading::open`] of `files`. What a panel dropped stays: it closed the
/// finding by a vote, no reviewer saw a repair.
fn left_open(files: &Files) -> Vec<String> {
    let list = |round: u32| files.get(&format!("findings-{round}.md"));
    let rounds: BTreeSet<u32> = files
        .keys()
        .filter_map(|name| reviewer_round(name).or_else(|| list_round(name)))
        .collect();
    // What a check settled, or holds open in its own list under its number.
    let mut closed = BTreeSet::new();
    let mut whole = BTreeSet::new();
    for round in &rounds {
        let Some(text) = list(*round) else {
            continue;
        };
        let mut answers = files
            .iter()
            .filter(|(name, _)| reviewer_round(name) == Some(*round));
        let checks =
            is_check(text) || after_of(text).is_some() || answers.any(|(_, text)| is_check(text));
        if !checks {
            whole.insert(*round);
        } else if let Some(source) = checked_round(*round, files) {
            whole.insert(*round);
            let settled = text
                .lines()
                .filter_map(|line| line.strip_prefix("settled:"));
            let settled = settled.flat_map(|line| line.split(','));
            let settled = settled.filter_map(|number| number.trim().parse::<u32>().ok());
            let held = findings(text).into_iter().map(|item| item.0);
            closed.extend(settled.chain(held).map(|number| (source, number)));
        }
    }
    let blocking = |text: &str| -> Vec<u32> {
        let items = findings(text).into_iter();
        items.filter(|item| item.1).map(|item| item.0).collect()
    };
    let mut open = Vec::new();
    for round in rounds {
        for number in list(round).map_or_default(|text| blocking(text)) {
            if !closed.contains(&(round, number)) {
                let decided = Decision::closing(files, round, number).is_some();
                let decided = if decided { "-decided" } else { "" };
                open.push(format!("{round}.{number}{decided}"));
            }
        }
        if whole.contains(&round) {
            continue;
        }
        open.push(format!("round-{round}"));
        for (name, text) in files {
            if let Some((_, reviewer)) = reviewer_file(name).filter(|(of, _)| *of == round) {
                let own = blocking(text).into_iter();
                open.extend(own.map(|number| format!("{round}.{reviewer}.{number}")));
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::checks::merge;

    fn open(files: &[(&str, &str)]) -> Vec<String> {
        let files = files.iter();
        left_open(
            &files
                .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
                .collect(),
        )
    }

    /// Only a check that its checkers' files make closes a finding; a later
    /// list of something else, or an answer not merged yet, leaves it open.
    #[test]
    fn a_finding_stays_open_until_a_check_closes_it() {
        let review = ("findings-1.md", "## 1. blocking: a bug\nx\n");
        let job = ("findings-2.md", "## 1. blocking: the job unit failed\n");
        assert_eq!(open(&[review, job]), ["1.1", "2.1"]);
        let forged = ("findings-2.md", "settled: 1\nlater: none\n");
        assert_eq!(open(&[review, forged]), ["1.1", "round-2"]);
        let begun = ("findings-3-codex.md", "## 1. blocking: another\n");
        assert_eq!(open(&[review, begun]), ["1.1", "round-3", "3.codex.1"]);
        let answer = |into: u32, settled: &str| {
            let text = format!(
                "heads: {}\nsettled: {settled}\nlater: none\n",
                "a".repeat(40)
            );
            (format!("findings-{into}-codex.md"), text)
        };
        // With a job's list of the same number between them, nothing tells
        // which of the two the check was of.
        for (between, left) in [(None, vec![]), (Some(job), vec!["1.1", "2.1", "round-3"])] {
            let own = [
                Some(review),
                Some(("findings-1-codex.md", review.1)),
                between,
            ];
            let own = own.into_iter().flatten();
            let own = own.map(|(name, text)| (name.to_owned(), text.to_owned()));
            let mut files: Files = own.chain([answer(3, "1")]).collect();
            let list = merge(1, 3, &["codex".to_owned()], &files).expect("check");
            files.insert("findings-3.md".to_owned(), list.text);
            assert_eq!(left_open(&files), left);
        }
    }
}
