//! What a step's own files show of its last reading, for a merge no review
//! agreed to (#10275).

use super::super::{
    agreement,
    checks::checked_round,
    handback::compiled,
    inputs,
    rounds::{after_of, is_check, round_of_any},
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
    /// The commit the diff of that reading started at, where its round
    /// recorded it.
    pub bases: Vec<Option<String>>,
    /// The blocking findings, answered or not, that no check closed, as
    /// `<round>.<number>`, with `-decided` where the owner decided one. For a
    /// round with no list, or one that its reviewers' answers don't make,
    /// `round-<n>` too, and its reviewers' own, `<round>.<reviewer>.<number>`. `unknown` where no round is known.
    pub open: Vec<String>,
}

/// Read what `step`'s files show of its last reading (#10275).
///
/// It is no verdict: whatever is in doubt counts as not read, or as open.
/// `reserved` gives the PRs, in order, that a round was reserved for, or none.
#[must_use]
pub fn last_reading(step: &Step<'_>, reserved: impl Fn(u32) -> Vec<String>) -> LastReading {
    let (heads, bases) = last_heads(step, &reserved).into_iter().unzip();
    LastReading {
        heads,
        bases,
        open: left_open(step, &reserved),
    }
}

/// The head and the base of each PR's last reading.
fn last_heads(
    step: &Step<'_>,
    reserved: &impl Fn(u32) -> Vec<String>,
) -> Vec<(Option<String>, Option<String>)> {
    let mut heads = vec![(None, None); step.prs.len()];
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
        let Some((prs, read)) = read_whole(step, &rows, round, reserved) else {
            continue;
        };
        for (pr, read) in prs.iter().zip(read).filter(|(_, read)| read != "-") {
            if let Some(at) = step.prs.iter().position(|own| own == pr)
                && heads[at].0.is_none()
            {
                let record = inputs::of_round(step.files, round).ok().flatten();
                let mut own = record.iter().flat_map(|record| &record.prs);
                let base = own.find(|own| own.reference == *pr);
                heads[at] = (Some(read), base.map(|own| own.base.clone()));
            }
        }
    }
    heads
}

/// The PRs of `round`: its record's, else its reservation's, else the step's.
fn round_prs(
    step: &Step<'_>,
    round: u32,
    reserved: &impl Fn(u32) -> Vec<String>,
) -> Option<Vec<String>> {
    if let Some(record) = inputs::of_round(step.files, round).ok()? {
        return Some(record.references());
    }
    let reserved = reserved(round);
    Some(if reserved.is_empty() {
        step.prs.to_vec()
    } else {
        reserved
    })
}

/// The PRs of `round` and the head it read of each, when its answers are
/// answers, agree, and read the whole change.
fn read_whole(
    step: &Step<'_>,
    rows: &[UsageRow],
    round: u32,
    reserved: &impl Fn(u32) -> Vec<String>,
) -> Option<(Vec<String>, Vec<String>)> {
    let record = inputs::of_round(step.files, round).ok()?;
    if !agreement::whole(step, record.as_ref()) {
        return None;
    }
    let prs = round_prs(step, round, reserved)?;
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

/// [`LastReading::open`] of `step`. What a panel dropped stays: it closed the
/// finding by a vote, no reviewer saw a repair.
fn left_open(step: &Step<'_>, reserved: &impl Fn(u32) -> Vec<String>) -> Vec<String> {
    let files = step.files;
    let list = |round: u32| files.get(&format!("findings-{round}.md"));
    // A round only recorded, or only its calls, counts: its answers are missing.
    let rounds: BTreeSet<u32> = files.keys().filter_map(|name| round_of_any(name)).collect();
    // As in a new session, for a step whose rounds nobody posted.
    if rounds.is_empty() {
        return vec!["unknown".to_owned()];
    }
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
        // The answers read what the round's record says.
        let agree = || {
            let prs = round_prs(step, *round, reserved);
            prs.is_some_and(|prs| inputs::read_in(files, *round, &prs).is_ok())
        };
        if !checks {
            let reviewed = files.contains_key(&format!("triage-{round}.md"))
                || files
                    .keys()
                    .any(|name| reviewer_round(name) == Some(*round));
            // A list of no review, as of a failed job, hides no answer.
            if !reviewed || compiled::check(*round, files, step.migrated).is_ok() {
                whole.insert(*round);
            }
        } else if let Some(source) = checked_round(*round, files).filter(|_| agree()) {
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
    use crate::implement_epic::{
        checks::{Files, merge},
        inputs::{Inputs, PrInput},
        table::StepKind,
    };

    fn left(files: &Files) -> Vec<String> {
        let step = Step {
            name: "s1",
            kind: StepKind::Issue,
            files,
            usage: None,
            prs: &["o/r#7".to_owned()],
            heads: &[],
            migrated: false,
            recheck: None,
            issue: None,
        };
        left_open(&step, &|_| Vec::new())
    }

    fn of(files: &[(&str, &str)]) -> Files {
        let files = files.iter();
        files
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect()
    }

    const JOB: (&str, &str) = ("findings-2.md", "## 1. blocking: the job unit failed\n");

    /// Round 1: a review of two blocking findings, compiled whole.
    fn review() -> Files {
        let head = "a".repeat(40);
        let found = "## 1. blocking: a bug\nx\n\n## 2. blocking: another\ny\n";
        let fixes = "## 1. blocking: a bug\nFix 1a: x\nsettled: accepted\n\n## 2. blocking: another\nFix 2a: y\nsettled: accepted\n";
        of(&[
            ("findings-1-codex.md", &format!("heads: {head}\n\n{found}")),
            (
                "triage-1.md",
                "reviewers: codex\n\n## 1. accepted: a bug\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): x\n\n## 2. accepted: another\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): y\n",
            ),
            ("findings-1.md", &format!("heads: {head}\n\n{fixes}")),
        ])
    }

    /// Add round 3, a check at `head` that settles both of round 1's findings.
    fn check(files: &mut Files, head: &str) {
        let text = format!("heads: {head}\nsettled: 1, 2\nlater: none\n");
        files.insert("findings-3-codex.md".to_owned(), text);
        let list = merge(1, 3, &["codex".to_owned()], files).expect("check");
        files.insert("findings-3.md".to_owned(), list.text);
    }

    /// Only a check that its checkers' files make closes a finding; a later
    /// list of something else, or an answer not merged yet, leaves it open.
    #[test]
    fn a_finding_stays_open_until_a_check_closes_it() {
        let whole = review();
        assert_eq!(left(&whole), ["1.1", "1.2"]);
        let with = |(name, text): (&str, &str)| {
            let mut files = whole.clone();
            files.insert(name.to_owned(), text.to_owned());
            left(&files)
        };
        assert_eq!(with(JOB), ["1.1", "1.2", "2.1"]);
        let forged = ("findings-2.md", "settled: 1\nlater: none\n");
        assert_eq!(with(forged), ["1.1", "1.2", "round-2"]);
        let begun = ("findings-3-codex.md", "## 1. blocking: a third\n");
        assert_eq!(with(begun), ["1.1", "1.2", "round-3", "3.codex.1"]);
        // Its call ended and its answer was never posted.
        assert_eq!(with(("inputs-3.md", "")), ["1.1", "1.2", "round-3"]);
        let mut checked = whole.clone();
        check(&mut checked, &"b".repeat(40));
        assert_eq!(left(&checked), Vec::<String>::new());
        // Two lists with those numbers: nothing tells which one it checked.
        let two = "## 1. blocking: the job unit failed\n\n## 2. blocking: the job doc failed\n";
        let mut unclear = whole;
        unclear.insert(JOB.0.to_owned(), two.to_owned());
        check(&mut unclear, &"b".repeat(40));
        assert_eq!(left(&unclear), ["1.1", "1.2", "2.1", "2.2", "round-3"]);
    }

    /// A list that leaves out what a reviewer raised hides none of it.
    #[test]
    fn a_list_its_review_does_not_make_hides_no_finding() {
        let mut files = review();
        let list = files.get_mut("findings-1.md").expect("list");
        list.truncate(list.find("## 2.").expect("the second"));
        assert_eq!(left(&files), ["1.1", "round-1", "1.codex.1", "1.codex.2"]);
    }

    /// A check whose record names another head than its answers closes nothing.
    #[test]
    fn a_check_that_its_record_contradicts_closes_nothing() {
        let (read, other) = ("b".repeat(40), "c".repeat(40));
        for (recorded, open) in [(&read, 0), (&other, 3)] {
            let mut files = review();
            check(&mut files, &read);
            let record = Inputs {
                step: "s1".to_owned(),
                round: 3,
                role: "check".to_owned(),
                source: Some(1),
                panel: vec!["codex".to_owned()],
                prs: vec![PrInput {
                    reference: "o/r#7".to_owned(),
                    head: recorded.clone(),
                    base: "d".repeat(40),
                    merged: false,
                    source_project: "o/r".to_owned(),
                    source_branch: "fix".to_owned(),
                    target: "main".to_owned(),
                    target_revision: "e".repeat(40),
                    merge_commit: "-".to_owned(),
                }],
                ..Inputs::default()
            };
            files.insert(Inputs::file(3), record.text());
            let left = left(&files);
            assert_eq!(left.len(), open, "{left:?}");
        }
    }
}
