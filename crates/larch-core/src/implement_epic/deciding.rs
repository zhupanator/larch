//! What an epic's run decides without the operator (#10679).
//!
//! Only a wall is the operator's: what no agent of the run can change or decide with
//! its means. Everything else the run decides itself, once, and says so in the step's
//! note. Where each way left would break a rule of safety, the step is given up: a row
//! holds it and what depends on it, asks nothing, and the run's end names it.

use super::{
    lift::note_parts,
    table::{Step, WaitingKind, WaitingRow, one_line},
};

/// The walls that the session can name, each with what it is.
const WALLS: [(&str, &str); 6] = [
    ("login", "an account has to sign in"),
    (
        "money",
        "a quota or a limit that the operator set is used up",
    ),
    ("access", "an account lacks a right"),
    ("approval", "the project requires a person's approval"),
    ("person", "the work is a person's own"),
    ("order", "the operator's words keep it for the operator"),
];
const WALL: &str = "Wall (";
pub(super) const ENTRY: &str = "decided alone ";
const GIVEN_UP: &str = "given up: ";
/// How many characters of what was open a note keeps: they tell one decision from another.
const ABOUT: usize = 160;
/// The minutes that work waits for what passes by itself, one pause after another. The
/// last is that of each further one.
const PAUSES: [i64; 6] = [10, 20, 40, 60, 120, 240];

/// The words of a question that waits at the wall `wall`.
///
/// # Errors
/// Names the walls when it is none of them.
pub fn at_wall(wall: &str, why: &str) -> Result<String, String> {
    if WALLS.iter().any(|(name, _)| *name == wall) {
        return Ok(format!("{WALL}{wall}): {}", one_line(why)));
    }
    let all = WALLS.map(|(name, what)| format!("{name} ({what})"));
    Err(format!("`{wall}` is no wall: {}", all.join(", ")))
}

/// Whether `why` is [`at_wall`]'s.
#[must_use]
pub fn is_at_wall(why: &str) -> bool {
    why.strip_prefix(WALL)
        .and_then(|rest| rest.split_once("): "))
        .is_some_and(|(wall, _)| WALLS.iter().any(|(name, _)| *name == wall))
}

/// How long the pause after `before` others is, in seconds. They grow, and never end: what
/// waits is not given up for how often it was tried.
#[must_use]
pub fn pause(before: usize) -> i64 {
    let last = PAUSES.len() - 1;
    PAUSES[before.min(last)] * 60
}

/// The words of the row that gives a step up for `why`.
#[must_use]
pub fn given_up_for(why: &str) -> String {
    format!("{GIVEN_UP}{}", one_line(why))
}

/// Why the step that `row` holds was given up; `None` for any other row.
#[must_use]
pub fn given_up(row: &WaitingRow) -> Option<&str> {
    let why = row.why.strip_prefix(GIVEN_UP);
    why.filter(|_| row.kind == WaitingKind::Decision)
}

fn about(asked: &str) -> String {
    let words = one_line(asked).replace(';', ",").replace('"', "'");
    words.chars().take(ABOUT).collect()
}

/// The entry for the run's decision `choice` on what was `asked`, the one after `had`
/// others: its number keeps one that says the same apart.
#[must_use]
pub fn entry(had: usize, asked: &str, choice: &str, why: &str) -> String {
    let words = |text: &str| one_line(text).replace(';', ",");
    format!(
        "{ENTRY}{}: \"{}\" {}. Why: {}",
        had + 1,
        about(asked),
        words(choice).trim_end_matches('.'),
        words(why)
    )
}

/// The entries of `note` that the run decided alone.
pub fn entries(note: &str) -> impl Iterator<Item = &str> {
    note_parts(note).filter(|part| part.starts_with(ENTRY))
}

/// How many findings and questions of `step` were decided without a reviewer or the
/// operator: what its hand-back counts, and its note's entries.
#[must_use]
pub fn alone(step: &Step) -> u32 {
    let own = u32::try_from(entries(&step.note).count()).unwrap_or(u32::MAX);
    step.decided_alone.unwrap_or_default().saturating_add(own)
}

/// Those of `entries` that decided the same as is `asked` now. They are told, and refuse
/// nothing: a run decides as often as it has to.
pub fn earlier<'a>(
    entries: impl Iterator<Item = &'a str>,
    asked: &str,
) -> impl Iterator<Item = &'a str> {
    let same = format!(": \"{}\" ", about(asked));
    entries.filter(move |entry| entry.contains(&same))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::{
        lift::with_note,
        table::{Step, StepKind},
    };

    #[test]
    fn only_a_named_wall_is_one() {
        for (wall, _) in WALLS {
            assert!(is_at_wall(&at_wall(wall, "sign in").expect("a wall")));
        }
        assert!(at_wall("doubt", "x").expect_err("none").contains("login ("));
        assert!(!is_at_wall("Wall (doubt): x"));
        assert!(!is_at_wall("Which way?"));
    }

    #[test]
    fn decisions_are_kept_and_counted_without_a_limit() {
        let mut step = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        step.decided_alone = Some(2);
        step.note = "size: 4".to_owned();
        let asked = "Is \"b\" in scope; or not?";
        for (had, asked) in [asked, asked, "one", "two", asked].into_iter().enumerate() {
            let entry = entry(had, asked, "It is; s1 does it.", "the plan; 2");
            step.note = with_note(&step.note, &entry);
        }
        assert_eq!(entries(&step.note).count(), 5, "{}", step.note);
        assert_eq!(alone(&step), 7);
        let same: Vec<&str> = earlier(entries(&step.note), asked).collect();
        assert_eq!(same.len(), 3, "{same:?}");
        assert!(
            same[0].ends_with("It is, s1 does it. Why: the plan, 2"),
            "{same:?}"
        );
    }

    #[test]
    fn the_pauses_grow_and_never_end() {
        let all: Vec<i64> = (0..100).map(pause).collect();
        assert!(all.is_sorted());
        assert_eq!((all[0], all[99]), (600, 4 * 3600));
    }
}
