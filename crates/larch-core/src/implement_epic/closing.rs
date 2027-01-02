//! The end of an epic of protocol 3 (contracts 16 and 22 of #10465, #9574): what is
//! missing before it may close, and the summary that the operator reads.
//!
//! An epic closes by the evidence of each phase, never by a phase's name. All
//! figures come from the records; nothing counts beside them.

use super::{
    cost::Amount,
    cost_table::{DOLLAR, Spent, dollars, ratio, short_reference},
    going_on::{Action, Course},
    grand_review::Reference,
    phases::{Phase, Position, SEARCHES},
    repair_children::ever_repaired_by,
    resolution::Account,
    table::Step,
    timeline::Entry,
};
use crate::review_engine::subject::{ItemId, Severity, Unit};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// The name of the comment, one for each session, that keeps the closing decision.
pub const DECISION: &str = "closing";

/// What stands for the text that is not made public.
const KEPT_BACK: &str = "The epic is done. This copy was kept on the epic, which others may read: the session's own words and the titles of findings are only in the run's files.";

/// What the records of the final review say at the end of the epic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    pub course: Course,
    /// How the harms were settled that the review left. `None` when nothing began it.
    pub resolution: Option<Account>,
    /// Every defect that the resolution took up.
    pub taken: BTreeSet<ItemId>,
    /// What became of each finding, by [`traced`](super::repair_children::traced).
    /// Only the operator may read of them.
    pub findings: Vec<String>,
    /// What else isn't finished, such as a finding that needs an issue.
    pub open: Vec<String>,
    /// The older defects that go to no tracker, each with why. Only the operator may
    /// read of them.
    pub unfiled: Vec<String>,
    /// What nobody could examine to the end, by its name and why. It doesn't count as
    /// met. Only the operator may read of it.
    pub unseen: Vec<String>,
    /// The smaller defects that the checks saw beside the repairs. Only the operator may
    /// read of them.
    pub smaller: Vec<String>,
    /// The files on this machine that hold the private findings.
    pub private: Vec<String>,
}

/// Each piece of evidence that the review of an epic at `position` still lacks, a
/// line each. With none the epic may close, as far as its review goes.
#[must_use]
pub fn missing(position: Position, review: Result<&Review, &str>) -> Vec<String> {
    let mut lines = Vec::new();
    if position.phase != Phase::Closing {
        lines.push(format!("missing phase closing: the epic is at {position}"));
    }
    let review = match review {
        Ok(review) => review,
        Err(why) => {
            lines.push(format!("missing the final review's records: {why}"));
            return lines;
        }
    };
    let last = review.course.decided.iter().rev();
    let last = last.map(|(place, _)| (&place.unit, place.round));
    let mut last = last.filter(|(unit, _)| matches!(unit, Unit::Epic { .. }));
    let Position { cycle, round, .. } = position;
    let is_last = |(unit, its): (&Unit, u8)| match unit {
        Unit::Epic { cycle: of } if *of == cycle => its == round,
        // The last cycle searches nothing.
        Unit::Epic { cycle: of } => *of == SEARCHES && cycle > SEARCHES,
        _ => false,
    };
    if !last.next().is_some_and(is_last) {
        lines.push(format!(
            "missing review cycle {cycle} round {round}: it isn't the last on record"
        ));
    }
    let nothing = Account::default();
    let resolved = review.resolution.as_ref().unwrap_or(&nothing);
    for action in &review.course.due {
        match action {
            Action::Freeze { cycle } => {
                lines.push(format!("missing review cycle {cycle}: its snapshot"));
            }
            Action::Search { cycle, round } => {
                lines.push(format!("missing review cycle {cycle} round {round}"));
            }
            Action::Repair(place) => lines.push(format!(
                "missing repairs of {place}: not each of its findings has a child"
            )),
            Action::Wait(steps) => {
                lines.extend(steps.iter().map(|step| format!("missing repair {step}")));
            }
            Action::Verify { cycle } => {
                lines.push(format!("missing check of the repairs of cycle {cycle}"));
            }
            Action::CheckLate(prs) => {
                lines.extend(prs.iter().map(|pr| format!("missing check of late {pr}")));
            }
            Action::Resolve(harms) if harms.is_empty() && !resolved.frozen => {
                lines.push("missing resolution: nothing says that all was looked at".to_owned());
            }
            Action::Resolve(harms) => {
                // One that is taken up is settled by a resolution that is on record.
                let taken = |defect| resolved.frozen && review.taken.contains(defect);
                let unsettled = harms.iter().filter(|it| !taken(&it.defect));
                lines.extend(unsettled.map(|harm| {
                    let mut names: Vec<String> =
                        harm.findings.iter().map(ToString::to_string).collect();
                    // What a child's review left has no finding.
                    if names.is_empty() {
                        names.push(harm.defect.to_string());
                    }
                    format!("missing resolution of {}", names.join(", "))
                }));
            }
        }
    }
    let open = resolved.open.iter().chain(&review.open);
    lines.extend(open.map(|what| format!("missing {what}")));
    let untold = resolved.left.iter().filter(|it| it.told.is_empty());
    lines.extend(untold.map(|it| {
        let what = if it.regression {
            "regression"
        } else {
            "defect"
        };
        format!(
            "missing disclosure of the {what} {} that stays in {}",
            it.name, it.project
        )
    }));
    lines
}

/// The phase that `step` was made in.
#[must_use]
pub fn phase_of(step: &Step) -> Phase {
    let findings = ever_repaired_by(step);
    if findings.iter().any(Reference::is_remedied) {
        Phase::Resolution
    } else if findings.is_empty() {
        Phase::Children
    } else {
        Phase::Repairs
    }
}

/// The note of a move, in the run's log. It has no word `round`, which the log
/// puts a step's round after.
#[must_use]
pub fn moved(
    Position {
        phase,
        cycle,
        round,
    }: Position,
) -> String {
    format!("{MOVED}{} C{cycle}-R{round}", phase.as_str())
}

/// The position that a note tells of: [`moved`] read back.
pub(super) fn told(note: &str) -> Option<Position> {
    let (phase, at) = note.strip_prefix(MOVED)?.split_once(" C")?;
    let (cycle, round) = at.split_once("-R")?;
    Some(Position {
        phase: Phase::parse(phase)?,
        cycle: cycle.parse().ok()?,
        round: round.parse().ok()?,
    })
}

const MOVED: &str = "the epic is now at ";

/// The seconds of each phase, in the order of [`Phase::ALL`], over the logs
/// of all sessions up to `now`. `None` when the logs don't tell every move.
#[must_use]
pub fn times(entries: &[Entry], now: i64) -> Option<[i64; 5]> {
    let mut moves: Vec<(i64, Position)> = entries
        .iter()
        .filter(|entry| entry.label == "run" && entry.phase == "note")
        .filter_map(|entry| Some((entry.time, told(&entry.text)?)))
        .collect();
    moves.sort_by_key(|(time, _)| *time);
    // One that no checkpoint kept is told again once it is made again.
    moves.reverse();
    moves.dedup_by_key(|(_, to)| *to);
    moves.reverse();
    let mut spent = [0; 5];
    let (mut since, mut at) = (
        entries.iter().map(|entry| entry.time).min()?,
        Position::START,
    );
    for (time, to) in moves {
        at.may_become(to).ok()?;
        spent[at.phase as usize] += time - since;
        (since, at) = (time, to);
    }
    spent[at.phase as usize] += now - since;
    (at.phase == Phase::Closing).then_some(spent)
}

/// The figures of an epic's end.
#[derive(Clone, Copy, Debug)]
pub struct Figures<'a> {
    pub times: Option<[i64; 5]>,
    pub spent: Result<&'a Spent, &'a str>,
}

/// The summary's text: what the session `said`, then what the records say. Without
/// `said` it is the copy that the epic keeps, for all who can read the epic.
#[must_use]
pub fn summary(said: Option<&str>, review: &Review, figures: Figures<'_>) -> String {
    let mut text = said.unwrap_or(KEPT_BACK).trim_end().to_owned();
    text.push_str("\n\n");
    text += &rounds(&review.course);
    if said.is_some() && !review.findings.is_empty() {
        text += "\nWhat became of each finding, for you alone:\n";
        for one in &review.findings {
            let _ = writeln!(text, "- {one}");
        }
    }
    if !review.unseen.is_empty() {
        let count = counted(review.unseen.len(), "obligation");
        let _ = writeln!(
            text,
            "\nNobody could examine {count} of the epic, so nothing shows that it is met{}",
            if said.is_some() {
                ". For you alone:"
            } else {
                "."
            }
        );
        for one in review.unseen.iter().filter(|_| said.is_some()) {
            let _ = writeln!(text, "- {one}");
        }
    }
    if !review.smaller.is_empty() {
        let count = counted(review.smaller.len(), "smaller defect");
        let _ = writeln!(
            text,
            "\nThe checks of repairs saw {count} beside them, which nobody repaired{}",
            if said.is_some() {
                ". For you alone:"
            } else {
                "."
            }
        );
        for one in review.smaller.iter().filter(|_| said.is_some()) {
            let _ = writeln!(text, "- {one}");
        }
    }
    if let Some(resolved) = &review.resolution {
        text += &ended(resolved, said.is_some());
    }
    if said.is_some() && !review.unfiled.is_empty() {
        text += "\nOlder defects that went to no tracker, for you alone:\n";
        for one in &review.unfiled {
            let _ = writeln!(text, "- {one}");
        }
    }
    if said.is_some() && !review.private.is_empty() {
        text += "\nThe private records, on this machine:\n";
        for file in &review.private {
            let _ = writeln!(text, "- {file}");
        }
    }
    let kept = review.private.len() + review.unfiled.len();
    if said.is_none() && kept > 0 {
        let _ = writeln!(
            text,
            "\nOnly the operator can read more: {}.",
            counted(kept, "private record")
        );
    }
    text += &spent(figures, said.is_some());
    text.trim_end().to_owned()
}

/// The rounds and cycles with their counts.
fn rounds(course: &Course) -> String {
    let cycle = |unit: &Unit| match unit {
        Unit::Epic { cycle } => Some(*cycle),
        _ => None,
    };
    let places = || course.decided.iter().map(|(place, _)| &place.unit);
    let searches = places().filter_map(cycle).count();
    let cycles: BTreeSet<u8> = places()
        .filter_map(|unit| match unit {
            Unit::Repairs { cycle, .. } => Some(*cycle),
            unit => cycle(unit),
        })
        .collect();
    let mut text = format!(
        "The final review: {}, {}.\n",
        counted(cycles.len(), "cycle"),
        counted(searches, "round")
    );
    for (place, line) in &course.decided {
        let _ = match cycle(&place.unit) {
            Some(cycle) => writeln!(text, "- cycle {cycle}, {line}"),
            None => writeln!(text, "- {line}"),
        };
    }
    text
}

fn counted(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

/// What was settled other than by a repair, and what stays. Titles are only for
/// `ours`, the operator.
fn ended(resolved: &Account, ours: bool) -> String {
    let mut text = String::new();
    if ours && !(resolved.settled.is_empty() && resolved.left.is_empty()) {
        text += "\nThe next lines are for you alone: they tell of findings, which other readers may not see.\n";
    }
    if !resolved.settled.is_empty() {
        let _ = writeln!(
            text,
            "\nSettled other than by a whole repair ({}){}",
            resolved.settled.len(),
            if ours { ":" } else { "." }
        );
        for line in resolved.settled.iter().filter(|_| ours) {
            let _ = writeln!(text, "- {line}");
        }
    }
    if !resolved.left.is_empty() {
        text += "\nStill there at the end:\n";
    }
    if !ours && resolved.left.iter().any(|it| it.private) {
        text += "- what only a private record tells of\n";
    }
    for one in resolved.left.iter().filter(|it| ours || !it.private) {
        let severity = match one.severity {
            Severity::Critical => "critical",
            Severity::Blocking => "blocking",
        };
        let _ = write!(text, "- {} in {}, {severity}", one.name, one.project);
        if one.regression {
            text += ", brought by a remedy";
        }
        if let Some(what) = one.what.as_ref().filter(|_| ours) {
            let _ = write!(text, ": {what}");
        }
        if ours {
            let _ = write!(text, "; told in {}", one.told.join(", "));
            if !one.unmet.is_empty() {
                let _ = write!(text, "; exit criteria not met: {}", one.unmet.join("; "));
            }
        }
        text.push('\n');
    }
    text
}

const fn title(phase: Phase) -> &'static str {
    match phase {
        Phase::Children => "the epic's own steps",
        Phase::GrandReview => "the final review's rounds",
        Phase::Repairs => "its repairs and their checks",
        Phase::Resolution => "its resolution",
        Phase::Closing => "the closing",
    }
}

/// What a fault says may name files here, so only `ours`, the operator's copy, has it.
fn spent(Figures { times, spent }: Figures<'_>, ours: bool) -> String {
    let mut text = "\nTime and dollars by phase, up to the closing:\n".to_owned();
    for (at, phase) in Phase::ALL.into_iter().enumerate() {
        let time = times.map_or_else(
            || "time unknown".to_owned(),
            |times| format!("{} h {} min", times[at] / 3600, times[at] % 3600 / 60),
        );
        let cost = spent.map_or_else(|_| "?".to_owned(), |spent| spent.phases[at].show(dollars));
        let _ = writeln!(text, "- {}: {time}, {cost}", title(phase));
    }
    let spent = match spent {
        Ok(spent) => spent,
        Err(why) => {
            let why = if ours {
                format!(": {why}")
            } else {
                String::new()
            };
            let _ = writeln!(text, "- the cost can't be read{why}");
            return text;
        }
    };
    let since = (spent.since.as_ref()).map_or_else(String::new, |key| {
        format!(", incomplete from session {key} on")
    });
    let _ = writeln!(
        text,
        "- the sessions, the loop and what no step owns, without what the closing still costs: {}\n- in all: {}{since}",
        spent.shared.show(dollars),
        spent.total().show(dollars)
    );
    let mut issues: BTreeMap<&str, Amount> = BTreeMap::new();
    for (issue, amount) in &spent.issues {
        let sum = issues.entry(issue).or_default();
        *sum = sum.plus(*amount);
    }
    if issues.is_empty() {
        return text;
    }
    let count = issues.len() as u128 * DOLLAR;
    let each = |sum: Amount| sum.show(|sum| ratio(sum, count, 2));
    // Two projects can have one last name.
    let short: BTreeSet<String> = issues.keys().map(|it| short_reference(it)).collect();
    let name = |issue: &str| {
        if short.len() < issues.len() {
            issue.to_owned()
        } else {
            short_reference(issue)
        }
    };
    let list: Vec<String> = (issues.iter())
        .map(|(issue, sum)| format!("{} {}", name(issue), sum.show(dollars)))
        .collect();
    let _ = writeln!(
        text,
        "\nDollars of each finished issue, repairs too: {}. On average {}, and {} with a share of all else.",
        list.join(", "),
        each(issues.values().copied().sum()),
        each(spent.total())
    );
    text
}

#[cfg(test)]
mod tests;
