//! `larch audit-epic-run thread` (#9238): check the list the session merged,
//! and write the thread one round of the vote reads.
//!
//! It reads only the run directory and calls no forge.

use super::stage;
use crate::implement_epic_commands::{Outcome, Verb};
use clap::Args;
use larch_core::{
    audit_epic_run::{
        decisions::{DECISIONS_FILE, above_zero, counted_items},
        panel::sorted::batch,
        read_run,
        vote::{
            LIST_FILE, NOTHING_VOTED, ROSTER, VOTED_FILE,
            list::{List, change_ids, finding_ids},
            roster_with,
            thread::{
                Votes, is_vote_of, item_count, open_items, render, tally_file, thread_file,
                vote_file,
            },
            voters,
        },
    },
    implement_epic::{
        panel_pins::Cli,
        sorting::{
            Route,
            record::{Batch, CALLS},
        },
    },
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// The proposal whose changes the list merges.
const PROPOSAL_FILE: &str = "proposal.md";
/// How many failed calls put a reviewer out of the review.
const OUT_AFTER: usize = 2;

#[derive(Args)]
pub struct ThreadArgs {
    /// The run directory `start` claimed.
    #[arg(long)]
    pub run: PathBuf,
    /// The round of the vote, from 1.
    #[arg(long)]
    pub round: String,
}

/// The text of a file; `None` when there is none.
pub(super) fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The text of a file that must be there and hold something.
pub(super) fn read_filled(path: &Path) -> Result<String, String> {
    read(path)?
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("no {}, or it is empty", path.display()))
}

/// The reviews there are. In round 1 each reviewer must be done: its review
/// is written, or its call failed twice.
pub(super) fn reviews(run: &Path, round: usize) -> Result<Vec<(Cli, String)>, String> {
    let mut written = Vec::new();
    let mut pending = Vec::new();
    // An earlier audit's Cursor review still reads; only the roster owes one.
    for reviewer in Cli::ALL {
        let name = reviewer.as_str();
        if let Some(text) = read(&run.join(format!("review-{name}.md")))? {
            written.push((reviewer, text));
            continue;
        }
        let failed = read(&run.join("panel").join(name).join("review-1.failed"))?;
        let failures = failed
            .iter()
            .flat_map(|text| text.lines())
            .filter(|line| !line.trim().is_empty())
            .count();
        if failures < OUT_AFTER && ROSTER.contains(&reviewer) {
            pending.push(name);
        }
    }
    if round > 1 {
        return Ok(written);
    }
    if !pending.is_empty() {
        return Err(format!(
            "the reviews of {} are not done",
            pending.join(", ")
        ));
    }
    if written.is_empty() {
        return Err("no review written: every reviewer failed twice".to_owned());
    }
    Ok(written)
}

/// The bug findings the judge discarded, by their ids. A round past the first
/// of a vote that has no sorting at all is an earlier larch's.
fn sorted(run: &Path, round: usize, reviews: &[(Cli, String)]) -> Result<Vec<String>, String> {
    let Some(batch) = batch(reviews) else {
        return Ok(Vec::new());
    };
    let files = sort_files(run, &batch)?;
    if round > 1 && files.is_empty() {
        return Ok(Vec::new());
    }
    let sorted = batch.read(
        &files,
        "the reviews' bugs are not sorted: run larch audit-epic-run sort first",
    )?;
    Ok(sorted
        .routed(Route::Discard)
        .flat_map(|claim| &claim.from)
        .map(|(reviewer, number)| format!("{reviewer}-{number}"))
        .collect())
}

/// The files `batch`'s sorting has left in the run directory.
pub(super) fn sort_files(run: &Path, batch: &Batch) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for name in CALLS
        .map(|call| batch.call_file(call))
        .into_iter()
        .chain([batch.file()])
    {
        if let Some(text) = read(&run.join(&name))? {
            files.insert(name, text);
        }
    }
    Ok(files)
}

/// Whether any ballot of `round` is written.
fn vote_begun(run: &Path, round: usize) -> Result<bool, String> {
    let failed = |error: io::Error| format!("{}: {error}", run.display());
    for entry in fs::read_dir(run).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        if is_vote_of(&name.to_string_lossy(), round) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The panel of `round`: its second seat is Cursor's in an earlier audit's
/// round, and each round has one. The ballots tell whose it is; where both
/// voted, the one that reviewed.
pub(super) fn round_roster(run: &Path, round: usize) -> Result<[Cli; 4], String> {
    let only = |found: [bool; 2]| match found {
        [true, false] => Some(Cli::Cursor),
        [false, true] => Some(Cli::Sonnet),
        _ => None,
    };
    let there = |path: PathBuf| read(&path).map(|text| text.is_some());
    let seat = [Cli::Cursor, Cli::Sonnet].map(Cli::as_str);
    let [cursor, sonnet] = seat.map(|name| there(run.join(vote_file(round, name))));
    let voted = [cursor?, sonnet?];
    if voted == [true, true] {
        let [cursor, sonnet] = seat.map(|name| {
            let failed = run.join("panel").join(name).join("review-1.failed");
            Ok::<_, String>(there(run.join(format!("review-{name}.md")))? || there(failed)?)
        });
        return Ok(roster_with(only([cursor?, sonnet?]).unwrap_or(Cli::Sonnet)));
    }
    // A ballot still due is one that can be asked for.
    Ok(roster_with(only(voted).unwrap_or(Cli::Sonnet)))
}

/// The vote files there are of `round`'s own voters.
pub(super) fn round_votes(run: &Path, round: usize) -> Result<Votes, String> {
    let mut files = Vec::new();
    for voter in voters(round_roster(run, round)?) {
        if let Some(text) = read(&run.join(vote_file(round, voter)))? {
            files.push((voter, text));
        }
    }
    Ok(Votes { round, files })
}

/// The vote files of every round before `round`.
fn earlier_votes(run: &Path, round: usize) -> Result<Vec<Votes>, String> {
    (1..round).map(|round| round_votes(run, round)).collect()
}

/// Write `text` whole to `name` of the run directory, through a temporary file
/// no other can stand in for, and return its path.
pub(super) fn publish(run: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    let file = run.join(name);
    stage(run, text)?
        .persist(&file)
        .map_err(|error| format!("cannot publish {}: {error}", file.display()))?;
    Ok(file)
}

/// `thread`, writing the list's faults to `errors`, one a line.
pub fn thread(args: &ThreadArgs, errors: &mut impl Write) -> Verb {
    let round = above_zero(&args.round).ok_or("--round must be a whole number above 0")?;
    let run = args.run.as_path();
    read_run(run)?;
    let proposal = run.join(PROPOSAL_FILE);
    let mut ids = change_ids(&read_filled(&proposal)?)
        .map_err(|why| format!("{} {why}", proposal.display()))?;
    let decisions = read_filled(&run.join(DECISIONS_FILE))?;
    let reviews = reviews(run, round)?;
    let sorted = sorted(run, round, &reviews)?;
    for (reviewer, text) in &reviews {
        ids.extend(
            finding_ids(*reviewer, text)
                .map_err(|why| format!("review-{}.md {why}", reviewer.as_str()))?
                .into_iter()
                .filter(|id| !sorted.contains(id)),
        );
    }

    // The voters read this thread, and the tally checks their ballots by it.
    let file = run.join(thread_file(round));
    let frozen = if vote_begun(run, round)? {
        read(&file)?
    } else {
        None
    };
    let list_file = run.join(LIST_FILE);
    let text = read(&list_file)?.unwrap_or_default();
    let list = List::parse(&text);
    if frozen.is_none() && round == 1 && ids.is_empty() && list.items.is_empty() {
        let voted = publish(run, VOTED_FILE, NOTHING_VOTED)?;
        return Ok(Outcome::ok(vec![
            format!("wrote {}", voted.display()),
            "items 0".to_owned(),
            "done included 0 discarded 0 undecided 0".to_owned(),
        ]));
    }
    if text.trim().is_empty() {
        return Err(format!(
            "no {}, or it is empty: the session writes it",
            list_file.display()
        ));
    }

    if let Some(kept) = frozen {
        return Ok(Outcome::ok(vec![
            format!("kept {}", file.display()),
            format!("items {}", item_count(&kept)),
        ]));
    }

    let open = if round == 1 {
        None
    } else {
        let before = round - 1;
        let tally_path = run.join(tally_file(before));
        let tally = read(&tally_path)?
            .ok_or_else(|| format!("no {}: tally {before} comes first", tally_path.display()))?;
        let open = open_items(&tally);
        if open.is_empty() {
            return Err(format!(
                "round {before} left no item open: the vote is done"
            ));
        }
        Some(open)
    };

    let faults = list.faults(&ids, &counted_items(&decisions));
    if !faults.is_empty() {
        for fault in &faults {
            let _ = writeln!(errors, "{fault}");
        }
        return Err(format!(
            "{}: {} fault(s)",
            list_file.display(),
            faults.len()
        ));
    }
    if let Some(gone) = open
        .iter()
        .flatten()
        .find(|number| !list.items.iter().any(|item| item.number == **number))
    {
        return Err(format!(
            "item {gone} is open, and {} has no such item",
            list_file.display()
        ));
    }
    let items: Vec<_> = list
        .items
        .iter()
        .filter(|item| open.as_ref().is_none_or(|open| open.contains(&item.number)))
        .collect();
    let thread = render(round, &items, &earlier_votes(run, round)?);
    let file = publish(run, &thread_file(round), &thread)?;
    Ok(Outcome::ok(vec![
        format!("wrote {}", file.display()),
        format!("items {}", items.len()),
    ]))
}
