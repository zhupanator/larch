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
    /// The blocking findings, answered or not, that no check closed and no
    /// panel took up, as `<round>.<number>`, with `-decided` where the owner
    /// decided one. For a round with no list, `round-<n>` and its reviewers'
    /// own, `<round>.<reviewer>.<number>`.
    pub open: Vec<String>,
}

/// Read what `step`'s files show of its last reading (#10275). It is no
/// verdict: whatever is in doubt counts as not read, or as open.
#[must_use]
pub fn last_reading(step: &Step<'_>) -> LastReading {
    LastReading {
        heads: last_heads(step),
        open: left_open(step.files),
    }
}

fn last_heads(step: &Step<'_>) -> Vec<Option<String>> {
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
        let Some((prs, read)) = read_whole(step, &rows, round) else {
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
) -> Option<(Vec<String>, Vec<String>)> {
    let record = inputs::of_round(step.files, round).ok()?;
    if !agreement::whole(step, record.as_ref()) {
        return None;
    }
    let prs = record.map_or_else(|| step.prs.to_vec(), |record| record.references());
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

/// [`LastReading::open`] of `files`.
fn left_open(files: &Files) -> Vec<String> {
    let lists: Vec<u32> = files.keys().filter_map(|name| list_round(name)).collect();
    let older = |round: u32| lists.iter().copied().filter(move |list| *list < round);
    let (mut closed, mut taken) = (BTreeSet::new(), BTreeSet::new());
    for round in &lists {
        closed.extend(checked_round(*round, files));
        // A panel's list holds what it kept of the open findings it was given.
        let triage = files.get(&format!("triage-{round}.md"));
        let raised = triage.iter().flat_map(|text| text.lines());
        let given = raised
            .filter_map(|line| line.strip_prefix("raised:"))
            .flat_map(|line| line.split([',', ' ']))
            .filter_map(|word| word.strip_prefix("check-")?.parse::<u32>().ok());
        if let Some(check) = older(*round).max() {
            taken.extend(given.map(|number| (check, number)));
        }
    }
    let blocking = |text: &str| -> Vec<u32> {
        let items = findings(text).into_iter();
        items.filter(|item| item.1).map(|item| item.0).collect()
    };
    let mut open = Vec::new();
    let mut lists = lists;
    lists.sort_unstable();
    for round in lists.iter().filter(|round| !closed.contains(round)) {
        for number in blocking(&files[&format!("findings-{round}.md")]) {
            if !taken.contains(&(*round, number)) {
                let decided = Decision::closing(files, *round, number).is_some();
                let decided = if decided { "-decided" } else { "" };
                open.push(format!("{round}.{number}{decided}"));
            }
        }
    }
    let mut unlisted = BTreeSet::new();
    for (name, text) in files {
        if let Some((round, reviewer)) = reviewer_file(name)
            && !lists.contains(&round)
        {
            unlisted.insert(round);
            let own = blocking(text).into_iter();
            open.extend(own.map(|number| format!("{round}.{reviewer}.{number}")));
        }
    }
    open.extend(unlisted.iter().map(|round| format!("round-{round}")));
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(files: &[(&str, &str)]) -> Vec<String> {
        let files = files.iter();
        left_open(
            &files
                .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
                .collect(),
        )
    }

    /// Only a check that its checkers' files make closes a list; a later list
    /// of something else, or an answer not merged yet, leaves it open.
    #[test]
    fn a_finding_stays_open_until_a_check_or_a_panel_has_it() {
        let review = ("findings-1.md", "## 1. blocking: a bug\nx\n");
        let job = ("findings-2.md", "## 1. blocking: the job unit failed\n");
        assert_eq!(open(&[review, job]), ["1.1", "2.1"]);
        let forged = ("findings-2.md", "settled: 1\nlater: none\n");
        assert_eq!(open(&[review, forged]), ["1.1"]);
        let begun = ("findings-3-codex.md", "## 1. blocking: another\n");
        assert_eq!(open(&[review, begun]), ["1.1", "3.codex.1", "round-3"]);
        let panel = [
            review,
            ("triage-2.md", "## 1. contested: a bug\nraised: check-1\n"),
            ("findings-2.md", "none kept\n"),
        ];
        assert_eq!(open(&panel), Vec::<String>::new());
    }
}
