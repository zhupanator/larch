//! What each reviewer's new findings came to and cost (#9990).
//!
//! Reviews and repair checks are measured apart. A figure some record or
//! charge is missing for says so ([`Amount`]); none is guessed.

use super::{Route, key, record};
use crate::implement_epic::{
    answers,
    calls::Calls,
    checks::{Files, answered_by},
    cost::{
        Amount,
        cli::{CallKey, STATUSES},
    },
    inputs,
    panel_pins::Role,
    records::CostRow,
    reviewed::{numbered_file, reviewer_file},
    rounds,
    settle::{self, ItemOutcome},
};
use std::collections::{BTreeMap, BTreeSet};

/// The columns of the figures by reviewer.
pub const COLUMNS: [&str; 13] = [
    "Of",
    "Reviewer",
    "Claims",
    "Keep",
    "File",
    "Discard",
    "Unfiltered",
    "Survivors",
    "Unfiltered confirmed",
    "Survivors a claim",
    "Dollars",
    "Sorting",
    "Dollars a survivor",
];

/// The row of a round's whole panel, which counts a shared claim once.
const PANEL: &str = "panel";

/// Parts of a ten-thousandth of a dollar, so that a sorting call's shares add
/// up to it.
const PARTS: u128 = 1_000_000;

/// One merged claim: who found it and what the judge made of it, `None` for
/// one that went on unfiltered.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Judged {
    finders: BTreeSet<String>,
    route: Option<Route>,
}

/// A defect the settlement confirmed as requiring repair, once however many
/// claims named it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Confirmed {
    finders: BTreeSet<String>,
    kept: bool,
}

/// What one sorted round's files tell of its new findings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Measured {
    round: u32,
    /// Its role, [`Role::Review`] or [`Role::Check`].
    role: Role,
    /// Everyone who answered, those with no finding among them.
    reviewers: BTreeSet<String>,
    /// Everyone whose CLI the round's own ended-call files say ran, whatever
    /// came of it. Who was charged is the usage rows' to tell.
    called: BTreeSet<String>,
    /// Those of them who answered a part whose answer is not there: nobody can
    /// say what it held.
    lost: BTreeSet<String>,
    /// `None` when its record cannot be read.
    claims: Option<Vec<Judged>>,
    confirmed: Vec<Confirmed>,
    /// Whether the settlement has said of every claim whether it needs repair.
    settled: bool,
}

/// The sorted rounds of a step's `files`, by their records: one that no
/// reviewer answered is there too, for its calls' charges. An earlier larch's
/// rounds, which nothing sorted, are none of them.
#[must_use]
pub fn rounds_of(files: &Files, migrated: bool) -> Vec<Measured> {
    let numbers: BTreeSet<u32> = files
        .keys()
        .filter_map(|name| numbered_file(name, "inputs"))
        .filter(|round| inputs::asks_sorting(files, *round))
        .collect();
    numbers
        .into_iter()
        .map(|round| measured(files, round, migrated))
        .collect()
}

fn measured(files: &Files, round: u32, migrated: bool) -> Measured {
    let answers: BTreeMap<&str, &String> = files
        .iter()
        .filter_map(|(name, text)| {
            let (_, reviewer) = reviewer_file(name).filter(|(of, _)| *of == round)?;
            Some((reviewer, text))
        })
        .collect();
    let role = if answers.values().any(|text| rounds::is_check(text)) {
        Role::Check
    } else {
        files
            .get(&inputs::Inputs::file(round))
            .and_then(|record| inputs::calls_role(record))
            .unwrap_or(Role::Review)
    };
    // A checker that stood in found what the file of another's share holds.
    let by: BTreeMap<&str, String> = answers
        .iter()
        .map(|(reviewer, text)| (*reviewer, answered_by(role, reviewer, text).to_owned()))
        .collect();
    let reviewers = by.values().cloned().collect();
    let calls = Calls::bound(files, round);
    let called = calls.ran().into_iter().map(str::to_owned).collect();
    let lost = calls
        .answered_parts()
        .into_iter()
        .filter(|(reviewer, _)| !by.contains_key(reviewer))
        .map(|(_, by)| by.to_owned())
        .collect();
    let mut out = Measured {
        round,
        role,
        reviewers,
        called,
        lost,
        claims: None,
        confirmed: Vec::new(),
        settled: false,
    };
    let sorted = match record::read(files, round) {
        Err(_) => return out,
        Ok(None) => {
            out.claims = Some(Vec::new());
            out.settled = true;
            return out;
        }
        Ok(Some(sorted)) => sorted,
    };
    let finder = |name: &str| by.get(name).cloned().unwrap_or_else(|| name.to_owned());
    let judged = |at: usize, claim: &super::Claim| Judged {
        finders: claim.from.iter().map(|(name, _)| finder(name)).collect(),
        route: sorted
            .verdicts
            .as_ref()
            .and_then(|verdicts| Some(verdicts.get(at)?.decision.route())),
    };
    let claims: Vec<Judged> = sorted
        .inventory
        .claims
        .iter()
        .enumerate()
        .map(|(at, claim)| judged(at, claim))
        .collect();
    // The claims still to settle, by the ids a triage gives their findings.
    let open: Vec<(&super::Claim, &Judged)> = sorted
        .inventory
        .claims
        .iter()
        .zip(&claims)
        .filter(|(_, judged)| judged.route.is_none_or(|route| route == Route::Keep))
        .collect();
    let settlement = if open.is_empty() {
        Some(Vec::new())
    } else if role == Role::Check {
        confirmed_in_check(files, round, &open)
    } else {
        confirmed_in_review(files, round, migrated, &open)
    };
    out.settled = settlement.is_some();
    out.confirmed = settlement.unwrap_or_default();
    out.claims = Some(claims);
    out
}

/// The items of round `round`'s settled triage that get a fix, `None` before
/// all are settled.
fn confirmed_in_review(
    files: &Files,
    round: u32,
    migrated: bool,
    open: &[(&super::Claim, &Judged)],
) -> Option<Vec<Confirmed>> {
    let tally = settle::tally(round, files, migrated).ok()?;
    if !tally.due_compile() {
        return None;
    }
    let mut confirmed = Vec::new();
    for item in &tally.items {
        if !matches!(item.outcome, ItemOutcome::Fix { .. }) {
            continue;
        }
        let of_item: Vec<&Judged> = open
            .iter()
            .filter(|(claim, _)| {
                claim
                    .from
                    .iter()
                    .any(|(name, number)| item.raised.contains(&format!("{name}-{number}")))
            })
            .map(|(_, judged)| *judged)
            .collect();
        confirmed.extend(together(&of_item));
    }
    Some(confirmed)
}

/// The new findings of check `round` that an answer says were fixed, `None`
/// before every one of them is told.
fn confirmed_in_check(
    files: &Files,
    round: u32,
    open: &[(&super::Claim, &Judged)],
) -> Option<Vec<Confirmed>> {
    let numbers = given_numbers(files.get(&format!("findings-{round}.md"))?);
    let mut confirmed = Vec::new();
    for (claim, judged) in open {
        let number = numbers.get(&key(&claim.title, claim.texts.first()?))?;
        if fixed_after(files, round, *number)? {
            confirmed.extend(together(&[judged]));
        }
    }
    Some(confirmed)
}

/// The number `checks merge` gave each new claim of a check's `list`, by what
/// makes two findings equal.
fn given_numbers(list: &str) -> BTreeMap<(String, String), u32> {
    let mut sections: Vec<(u32, Option<&str>, String)> = Vec::new();
    for line in list.lines() {
        if let Some((number, _)) = rounds::finding_heading(line) {
            let title = line
                .split_once("blocking: ")
                .and_then(|(_, title)| title.trim_end().strip_suffix("(new)"));
            sections.push((number, title, String::new()));
        } else if let Some((_, _, text)) = sections.last_mut()
            && !line.starts_with("raised by:")
        {
            text.push_str(line);
            text.push('\n');
        }
    }
    sections
        .into_iter()
        .filter_map(|(number, title, text)| Some((key(title?, &text), number)))
        .collect()
}

/// Whether finding `number` of check `round` was fixed, by the answers to it
/// from there on: a dispute a later check settled needed no repair.
fn fixed_after(files: &Files, round: u32, number: u32) -> Option<bool> {
    let mut later: Vec<(u32, &String)> = files
        .iter()
        .filter_map(|(name, text)| Some((numbered_file(name, "findings")?, text)))
        .filter(|(of, _)| *of >= round)
        .collect();
    later.sort_unstable_by_key(|(of, _)| *of);
    let mut disputed = false;
    for (of, list) in later {
        let listed = list
            .lines()
            .any(|line| rounds::finding_heading(line).is_some_and(|(n, _)| n == number));
        if !listed {
            let settled = list
                .lines()
                .find_map(|line| line.strip_prefix("settled:"))
                .is_some_and(|rest| rest.split([',', ' ']).any(|n| n.parse() == Ok(number)));
            if disputed && settled {
                return Some(false);
            }
            continue;
        }
        let answers = files.get(&format!("answers-{of}.md"))?;
        if answers::fixed_numbers(answers).contains(&number) {
            return Some(true);
        }
        disputed = true;
    }
    None
}

/// One defect of the claims that name it; `None` of none.
fn together(claims: &[&Judged]) -> Option<Confirmed> {
    (!claims.is_empty()).then(|| Confirmed {
        finders: claims
            .iter()
            .flat_map(|claim| claim.finders.iter().cloned())
            .collect(),
        kept: claims.iter().any(|claim| claim.route.is_some()),
    })
}

/// The figures of one reviewer, or of the panel.
#[derive(Clone, Copy, Debug)]
struct Figures {
    claims: Amount,
    keep: Amount,
    file: Amount,
    discard: Amount,
    unfiltered: Amount,
    survivors: Amount,
    unfiltered_confirmed: Amount,
    /// In [`PARTS`]: its own calls, then its share of the sorting.
    found: Amount,
    sorting: Amount,
}

impl Figures {
    const ZERO: Self = Self {
        claims: Amount::ZERO,
        keep: Amount::ZERO,
        file: Amount::ZERO,
        discard: Amount::ZERO,
        unfiltered: Amount::ZERO,
        survivors: Amount::ZERO,
        unfiltered_confirmed: Amount::ZERO,
        found: Amount::ZERO,
        sorting: Amount::ZERO,
    };

    const fn count(&mut self, claim: &Judged) {
        let of = match claim.route {
            Some(Route::Keep) => &mut self.keep,
            Some(Route::File) => &mut self.file,
            Some(Route::Discard) => &mut self.discard,
            None => &mut self.unfiltered,
        };
        *of = of.plus(Amount::Known(1));
        self.claims = self.claims.plus(Amount::Known(1));
    }

    const fn confirm(&mut self, defect: &Confirmed) {
        let of = if defect.kept {
            &mut self.survivors
        } else {
            &mut self.unfiltered_confirmed
        };
        *of = of.plus(Amount::Known(1));
    }

    /// No record or answer tells its claims, so neither what they came to nor
    /// its share of the sorting.
    fn unread(&mut self) {
        for of in [
            &mut self.claims,
            &mut self.keep,
            &mut self.file,
            &mut self.discard,
            &mut self.unfiltered,
        ] {
            *of = of.lacking();
        }
        self.unsettled();
        self.sorting = self.sorting.lacking();
    }

    const fn unsettled(&mut self) {
        self.survivors = self.survivors.lacking();
        self.unfiltered_confirmed = self.unfiltered_confirmed.lacking();
    }

    fn cells(&self) -> Vec<String> {
        let count = |amount: Amount| amount.show(|n| n.to_string());
        let dollars =
            |amount: Amount| amount.show(|n| super::super::cost_table::dollars(n / PARTS));
        let all = self.found.plus(self.sorting);
        let ratio = |over: Amount, under: Amount, scale: u128| match (over, under) {
            (_, Amount::Known(0)) => "-".to_owned(),
            (Amount::Known(over), Amount::Known(under)) => {
                super::super::cost_table::ratio(over, under * scale, 2)
            }
            _ => "?".to_owned(),
        };
        vec![
            count(self.claims),
            count(self.keep),
            count(self.file),
            count(self.discard),
            count(self.unfiltered),
            count(self.survivors),
            count(self.unfiltered_confirmed),
            ratio(self.survivors, self.claims, 1),
            dollars(self.found),
            dollars(self.sorting),
            ratio(
                all,
                self.survivors,
                PARTS * super::super::cost_table::DOLLAR,
            ),
        ]
    }
}

/// The charges of one step's round: those of a reviewer's calls in `role`, or
/// of every sorting call. A call with no charge is missing.
fn charged(rows: &[&CostRow], round: u32, role: Role, reviewer: Option<&str>) -> Amount {
    let mut sum = None;
    for row in rows {
        let of = CallKey::parse(&row.key).is_some_and(|call| {
            call.role == role
                && call.round.parse() == Ok(round)
                && reviewer.is_none_or(|name| call.reviewer.as_str() == name)
                && STATUSES.contains(&call.status)
        });
        if of {
            sum = Some(sum.unwrap_or(Amount::ZERO).plus(row.cost));
        }
    }
    sum.unwrap_or(Amount::Unknown)
}

/// The table of each reviewer's figures over `steps`, each with its rounds and
/// its cost rows; `lacking` when some charge of any step may be missing. Empty
/// with no sorted round.
#[must_use]
pub fn table(steps: &[(&[Measured], Vec<&CostRow>)], lacking: bool) -> Vec<Vec<String>> {
    let mut table = Vec::new();
    for role in [Role::Review, Role::Check] {
        let mut by: BTreeMap<&str, Figures> = BTreeMap::new();
        let mut panel = Figures::ZERO;
        let mut any = false;
        for (measured, rows) in steps {
            for one in measured.iter().filter(|one| one.role == role) {
                if one.reviewers.is_empty()
                    && one.called.is_empty()
                    && callers(rows, one.round, role).is_empty()
                {
                    // Its record is there, and no call of it ended.
                    continue;
                }
                any = true;
                add(one, rows, &mut by, &mut panel);
            }
        }
        if !any {
            continue;
        }
        for (name, mut figures) in by.into_iter().chain([(PANEL, panel)]) {
            if lacking {
                figures.found = figures.found.lacking();
                figures.sorting = figures.sorting.lacking();
            }
            let mut cells = vec![role.as_str().to_owned(), name.to_owned()];
            cells.extend(figures.cells());
            table.push(cells);
        }
    }
    if !table.is_empty() {
        table.insert(0, COLUMNS.map(str::to_owned).to_vec());
    }
    table
}

/// Who was charged for a call of `role` in one step's round, whether it gave an
/// answer that counts or not.
fn callers(rows: &[&CostRow], round: u32, role: Role) -> BTreeSet<&'static str> {
    rows.iter()
        .filter_map(|row| CallKey::parse(&row.key))
        .filter(|call| call.role == role && call.round.parse() == Ok(round))
        .map(|call| call.reviewer.as_str())
        .collect()
}

/// Who was charged for a call of `role` in one step's round whose last attempt
/// gave an answer.
fn answerers(rows: &[&CostRow], round: u32, role: Role) -> BTreeSet<&'static str> {
    let mut last: BTreeMap<&str, (u32, bool)> = BTreeMap::new();
    for call in rows
        .iter()
        .filter_map(|row| CallKey::parse(&row.key))
        .filter(|call| call.role == role && call.round.parse() == Ok(round))
    {
        let Ok(attempt) = call.attempt.parse() else {
            continue;
        };
        let ended = (attempt, matches!(call.status, "ok" | "kept"));
        let newest = last.entry(call.reviewer.as_str()).or_insert(ended);
        *newest = (*newest).max(ended);
    }
    last.into_iter()
        .filter_map(|(name, (_, answered))| answered.then_some(name))
        .collect()
}

/// Add one round to its reviewers' figures and the panel's.
fn add<'a>(
    one: &'a Measured,
    rows: &[&CostRow],
    by: &mut BTreeMap<&'a str, Figures>,
    panel: &mut Figures,
) {
    let parts = |amount: Amount| amount.map(|sum| sum * PARTS);
    // A call with no charge at all is one whose charge is unknown.
    let mut found_by = callers(rows, one.round, one.role);
    found_by.extend(one.reviewers.iter().chain(&one.called).map(String::as_str));
    for name in found_by {
        let cost = parts(charged(rows, one.round, one.role, Some(name)));
        let figures = by.entry(name).or_insert(Figures::ZERO);
        figures.found = figures.found.plus(cost);
        panel.found = panel.found.plus(cost);
    }
    // An answer that a call gave and that is gone is no answer without findings.
    let mut unread = answerers(rows, one.round, one.role);
    unread.retain(|name| !one.reviewers.contains(*name));
    unread.extend(one.lost.iter().map(String::as_str));
    if one.claims.is_none() {
        unread.extend(one.reviewers.iter().map(String::as_str));
    }
    if one.claims.is_none() || !unread.is_empty() {
        panel.unread();
    }
    for name in unread {
        by.entry(name).or_insert(Figures::ZERO).unread();
    }
    let Some(claims) = &one.claims else {
        return;
    };
    if !claims.is_empty() {
        let sorting = parts(charged(rows, one.round, Role::Sort, None));
        panel.sorting = panel.sorting.plus(sorting);
        for claim in claims {
            panel.count(claim);
            let shares = (claims.len() * claim.finders.len()) as u128;
            for name in &claim.finders {
                let figures = by.entry(name).or_insert(Figures::ZERO);
                figures.count(claim);
                figures.sorting = figures.sorting.plus(sorting.map(|sum| sum / shares));
            }
        }
    }
    for defect in &one.confirmed {
        panel.confirm(defect);
        for name in &defect.finders {
            by.entry(name).or_insert(Figures::ZERO).confirm(defect);
        }
    }
    if !one.settled {
        panel.unsettled();
        for claim in claims {
            for name in &claim.finders {
                by.entry(name).or_insert(Figures::ZERO).unsettled();
            }
        }
    }
}

#[cfg(test)]
mod tests;
