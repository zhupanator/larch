//! Which round a step's first review has, or takes (#9798): `review-first`
//! and `round-review` read one reservation by one rule, so neither reserves a
//! round the other still has open.
//!
//! A reservation `round-<n>` is `<utc>[ <mark>]<TAB><PRs>`. The mark says which
//! command took it; an earlier larch's has none.

use super::{
    caps::REVIEW_CAP,
    checks::Files,
    inputs::{self, Inputs, REVIEW},
    reviewed::{heads_line, reviewer_file},
    rounds,
    sorting::record,
};
use std::collections::BTreeMap;

/// Which command took a round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mark {
    /// `review-first`: the step's first review.
    First,
    /// `round-review`: a review, or a check of its findings.
    Review,
}

impl Mark {
    const fn word(self) -> &'static str {
        match self {
            Self::First => "review-first",
            Self::Review => "round-review",
        }
    }
}

/// A reservation's text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reservation {
    pub mark: Option<Mark>,
    /// The PRs its call was given; none for `-`.
    pub prs: Vec<String>,
}

impl Reservation {
    /// Its line, reserved at `now`.
    #[must_use]
    pub fn line(&self, now: &str) -> String {
        let mark = self
            .mark
            .map_or_else(String::new, |mark| format!(" {}", mark.word()));
        let prs = if self.prs.is_empty() {
            "-".to_owned()
        } else {
            self.prs.join(",")
        };
        format!("{now}{mark}\t{prs}\n")
    }

    /// The reservation of `text`: one with no mark and no PR for a text of
    /// another form, whose number is taken all the same.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let Some((when, prs)) = text.trim_end().split_once('\t') else {
            return Self::default();
        };
        let word = when.split_once(' ').map(|(_, word)| word);
        Self {
            mark: [Mark::First, Mark::Review]
                .into_iter()
                .find(|mark| word == Some(mark.word())),
            prs: if prs == "-" {
                Vec::new()
            } else {
                prs.split(',').map(str::to_owned).collect()
            },
        }
    }
}

/// What a step's round files leave its first review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum First {
    /// No round of it is open: it takes the next number.
    New,
    /// Round `n` is open, prepared or not, its calls started or not, or its
    /// answers not sorted yet.
    Open(u32),
    /// The review rounds that ran are at the cap.
    Capped(Vec<u32>),
    /// A review has been read, or is past its calls: the rounds that show it.
    Later(Vec<u32>),
}

/// The state of a step's first review, by its trusted `files` and its
/// `reservations`. `names` are all its files, carried ones included.
///
/// `owing` is the round, if any, with a file whose post is not confirmed: a
/// review that no triage has read stays open until each is on the PR.
///
/// # Errors
/// A round's record not in its form.
pub fn first_review(
    files: &Files,
    names: &[String],
    reservations: &BTreeMap<u32, Reservation>,
    migrated: bool,
    owing: Option<u32>,
) -> Result<First, String> {
    let newest = newest(names);
    let trusted: Vec<String> = files.keys().cloned().collect();
    let ran = rounds::review_rounds(&trusted, |name| files.get(name).cloned());
    let read = |round: u32| {
        (owing != Some(round) && files.contains_key(&record::file(round)))
            || ["triage", "findings"]
                .iter()
                .any(|kind| files.contains_key(&format!("{kind}-{round}.md")))
    };
    let open = if let Some(round) = newest.filter(|round| !read(*round)) {
        // A round's record says what it is; only one with none asks the mark.
        let is_review = match inputs::of_round(files, round)? {
            Some(record) => {
                record.role == REVIEW
                    && (owing == Some(round)
                        || !whole_panel_answered(files, &record)
                        || unsorted(files, &record))
            }
            None => {
                !ran.contains(&round)
                    && reservations
                        .get(&round)
                        .is_some_and(|reservation| reservation.mark.is_some())
            }
        };
        is_review.then_some(round)
    } else {
        None
    };
    let others: Vec<u32> = ran
        .iter()
        .copied()
        .filter(|round| Some(*round) != open)
        .collect();
    let counted: Vec<u32> = rounds::cap_rounds(&trusted, |name| files.get(name).cloned(), migrated)
        .into_iter()
        .filter(|round| Some(*round) != open)
        .collect();
    Ok(if counted.len() >= REVIEW_CAP {
        First::Capped(counted)
    } else if !others.is_empty() {
        First::Later(others)
    } else {
        open.map_or(First::New, First::Open)
    })
}

/// Whether every reviewer of `record`'s panel has answered its round; not of a
/// record that names none.
fn whole_panel_answered(files: &Files, record: &Inputs) -> bool {
    let answer = |reviewer: &String| format!("findings-{}-{reviewer}.md", record.round);
    !record.panel.is_empty()
        && (record.panel.iter()).all(|reviewer| files.contains_key(&answer(reviewer)))
}

/// Whether only the sorting of the new findings is left of `record`'s round.
///
/// Its whole panel answered, and there is no `sort-<n>.md` yet. A sorting that
/// can't be read is not done either: `review-panel` says what is wrong with it.
#[must_use]
pub fn unsorted(files: &Files, record: &Inputs) -> bool {
    whole_panel_answered(files, record) && sorting_due(files, record.round)
}

/// Whether round `round`'s new findings still have to be sorted, once every
/// reviewer of it answered or is out.
#[must_use]
pub fn sorting_due(files: &Files, round: u32) -> bool {
    inputs::asks_sorting(files, round)
        && !files.contains_key(&record::file(round))
        && record::state(files, round) != Ok(record::State::Empty)
}

/// The newest round, when it is a review's that no triage or compiled list has
/// read yet: the one `review-first` may still have an outcome of.
///
/// # Errors
/// A round's record not in its form.
pub fn untriaged(files: &Files, names: &[String]) -> Result<Option<u32>, String> {
    let Some(round) = newest(names) else {
        return Ok(None);
    };
    let read = ["triage", "findings"]
        .iter()
        .any(|kind| files.contains_key(&format!("{kind}-{round}.md")));
    let review = inputs::of_round(files, round)?.is_some_and(|record| record.role == REVIEW);
    Ok((review && !read).then_some(round))
}

/// The newest round, when it is a review's whose triage or compiled list is
/// there and neither has an item: a clean review that `review-first` may have
/// been cut off in finishing (#9800).
///
/// # Errors
/// A round's record not in its form.
pub fn finishing(files: &Files, names: &[String]) -> Result<Option<u32>, String> {
    let Some(round) = newest(names) else {
        return Ok(None);
    };
    let read: Vec<&String> = ["triage", "findings"]
        .iter()
        .filter_map(|kind| files.get(&format!("{kind}-{round}.md")))
        .collect();
    let empty = !read.is_empty()
        && (read.iter()).all(|text| {
            heads_line(text).is_some() && !text.lines().any(|line| line.starts_with("## "))
        });
    let review = inputs::of_round(files, round)?.is_some_and(|record| record.role == REVIEW);
    Ok((review && empty).then_some(round))
}

/// Whether a reviewer answered round `round`.
#[must_use]
pub fn answered(files: &Files, round: u32) -> bool {
    files
        .keys()
        .any(|name| reviewer_file(name).is_some_and(|(of, _)| of == round))
}

/// The open round that `round-review` gives again instead of the next number.
///
/// It is one `review-first` took, or one with a review's record,
/// that no reviewer was called for. Two `round-review` calls with nothing
/// recorded between them take two numbers, as before `review-first`.
///
/// # Errors
/// As [`first_review`].
pub fn prepared(
    files: &Files,
    names: &[String],
    reservations: &BTreeMap<u32, Reservation>,
    migrated: bool,
) -> Result<Option<u32>, String> {
    let First::Open(round) = first_review(files, names, reservations, migrated, None)? else {
        return Ok(None);
    };
    let called = inputs::parts(files, round).next().is_some()
        || inputs::ended(files, round).next().is_some()
        || answered(files, round);
    let ours = reservations
        .get(&round)
        .is_some_and(|reservation| reservation.mark == Some(Mark::First))
        || inputs::of_round(files, round)?.is_some();
    Ok((ours && !called).then_some(round))
}

/// The newest round of any of the files `names`.
fn newest(names: &[String]) -> Option<u32> {
    names
        .iter()
        .filter_map(|name| rounds::round_of_any(name))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::inputs::PrInput;

    fn state(
        marks: &[(u32, Option<Mark>)],
        files: &[(&str, &str)],
    ) -> (Files, Vec<String>, BTreeMap<u32, Reservation>) {
        let files: Files = files
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect();
        let mut names: Vec<String> = files.keys().cloned().collect();
        names.extend(marks.iter().map(|(round, _)| format!("round-{round}")));
        let reservations = marks
            .iter()
            .map(|(round, mark)| {
                let prs = vec!["g/app#1".to_owned()];
                (*round, Reservation { mark: *mark, prs })
            })
            .collect();
        (files, names, reservations)
    }

    fn first(marks: &[(u32, Option<Mark>)], files: &[(&str, &str)], migrated: bool) -> First {
        let (files, names, reservations) = state(marks, files);
        first_review(&files, &names, &reservations, migrated, None).expect("state")
    }

    fn record(round: u32, role: &str) -> String {
        let pr = PrInput {
            reference: "g/app#1".to_owned(),
            ..PrInput::default()
        };
        let cells = |text: &str| {
            if text.is_empty() {
                "-".to_owned()
            } else {
                text.to_owned()
            }
        };
        Inputs {
            step: "s1".to_owned(),
            round,
            role: role.to_owned(),
            panel: vec!["codex".to_owned(), "sonnet".to_owned()],
            prs: vec![PrInput {
                head: cells(&pr.head),
                base: cells(&pr.base),
                source_project: cells(&pr.source_project),
                source_branch: cells(&pr.source_branch),
                target: cells(&pr.target),
                target_revision: cells(&pr.target_revision),
                merge_commit: cells(&pr.merge_commit),
                ..pr
            }],
            ..Inputs::default()
        }
        .text()
    }

    #[test]
    fn a_reservation_keeps_its_mark_and_an_earlier_larchs_has_none() {
        for mark in [None, Some(Mark::First), Some(Mark::Review)] {
            let kept = Reservation {
                mark,
                prs: vec!["g/app#1".to_owned(), "g/app#2".to_owned()],
            };
            assert_eq!(Reservation::parse(&kept.line("2026-01-02T00:00:00Z")), kept);
        }
        let none = Reservation::parse("2026-01-02T00:00:00Z\t-\n");
        assert_eq!(none, Reservation::default());
        assert_eq!(Reservation::parse(""), Reservation::default());
    }

    #[test]
    fn a_first_review_goes_on_in_its_open_round() {
        assert_eq!(first(&[], &[], false), First::New);
        for mark in [Mark::First, Mark::Review] {
            assert_eq!(first(&[(1, Some(mark))], &[], false), First::Open(1));
        }
        // A red's round, or an earlier larch's, tells nothing of a review.
        assert_eq!(first(&[(1, None)], &[], false), First::New);
        // A later round took its place.
        let later = [(1, Some(Mark::First)), (2, None)];
        assert_eq!(first(&later, &[], false), First::New);
        // Its record tells an unmarked round's kind, answers or none.
        let own = record(1, REVIEW);
        assert_eq!(
            first(&[(1, None)], &[("inputs-1.md", &own)], false),
            First::Open(1)
        );
        let answered = [("inputs-1.md", own.as_str()), ("findings-1-codex.md", "x")];
        assert_eq!(first(&[(1, None)], &answered, false), First::Open(1));
        let check = record(1, "check");
        assert_eq!(
            first(
                &[(1, Some(Mark::Review))],
                &[("inputs-1.md", &check)],
                false
            ),
            First::New
        );
    }

    #[test]
    fn a_read_review_and_a_capped_step_take_no_first_review() {
        let read = [("findings-1-codex.md", "x"), ("triage-1.md", "x")];
        let one = [(1, Some(Mark::First))];
        assert_eq!(first(&one, &read, false), First::Later(vec![1]));
        // The whole panel answered, or its answers are sorted already.
        let own = record(1, REVIEW);
        let bound = ("inputs-1.md", own.as_str());
        let (codex, sonnet) = (("findings-1-codex.md", "x"), ("findings-1-sonnet.md", "x"));
        assert_eq!(first(&one, &[bound, codex], false), First::Open(1));
        for past in [
            &[bound, codex, sonnet][..],
            &[bound, codex, ("sort-1.md", "x")],
        ] {
            assert_eq!(first(&one, past, false), First::Later(vec![1]));
        }
        // Its sorting is still due, or was stopped before its record; one of an
        // earlier larch's record never is.
        let new = "## 1. blocking: wrong\nsrc/a.rs:1\n";
        let (codex, sonnet) = (("findings-1-codex.md", new), ("findings-1-sonnet.md", "x"));
        for open in [
            &[bound, codex, sonnet][..],
            &[bound, codex, sonnet, ("sort-1-opus-1.md", "x")],
        ] {
            assert_eq!(first(&one, open, false), First::Open(1));
        }
        let sorted = [bound, codex, sonnet, ("sort-1.md", "x")];
        assert_eq!(first(&one, &sorted, false), First::Later(vec![1]));
        let earlier = own.replace(&format!("{}\n", inputs::SORTING), "");
        let earlier = [("inputs-1.md", earlier.as_str()), codex, sonnet];
        assert_eq!(first(&one, &earlier, false), First::Later(vec![1]));
        // Open while a post of it is owed, clean or sorted, until it is read.
        let owing = |files: &[(&str, &str)], round| {
            let (files, names, reservations) = state(&one, files);
            first_review(&files, &names, &reservations, false, Some(round)).expect("state")
        };
        let clean = [
            bound,
            ("findings-1-codex.md", "x"),
            ("findings-1-sonnet.md", "x"),
        ];
        assert_eq!(owing(&clean, 1), First::Open(1));
        assert_eq!(owing(&clean, 2), First::Later(vec![1]));
        assert_eq!(owing(&sorted, 1), First::Open(1));
        let triaged = [bound, codex, sonnet, ("triage-1.md", "x")];
        assert_eq!(owing(&triaged, 1), First::Later(vec![1]));
        // Answers with no record are an earlier larch's.
        assert_eq!(first(&one, &read[..1], false), First::Later(vec![1]));
        let full = [
            ("findings-1-codex.md", "x"),
            ("findings-2-codex.md", "x"),
            ("findings-3-codex.md", "x"),
        ];
        assert_eq!(first(&[], &full, false), First::Capped(vec![1, 2, 3]));
    }

    #[test]
    fn round_review_gives_a_preparation_again_until_a_reviewer_is_called() {
        let given = |marks: &[(u32, Option<Mark>)], files: &[(&str, &str)]| {
            let (files, names, reservations) = state(marks, files);
            prepared(&files, &names, &reservations, false).expect("state")
        };
        assert_eq!(given(&[(1, Some(Mark::First))], &[]), Some(1));
        assert_eq!(given(&[(1, Some(Mark::Review))], &[]), None);
        let own = record(1, REVIEW);
        let bound = ("inputs-1.md", own.as_str());
        assert_eq!(given(&[(1, Some(Mark::Review))], &[bound]), Some(1));
        let (part, text) = inputs::assignment(&own, 1, "codex", &[]);
        assert_eq!(
            given(&[(1, Some(Mark::First))], &[bound, (&part, &text)]),
            None
        );
    }
}
