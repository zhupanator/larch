//! What an epic's run decides without the operator (#10679).
//!
//! Only a wall is the operator's: what no agent of the run can change or decide with
//! its means. Everything else the run decides itself, once, and says so in the step's
//! note. Where each way left would break a rule of safety, the step is given up: a row
//! holds it and what depends on it, asks nothing, and the run's end names it.

use super::{
    is_token,
    lift::note_parts,
    skill_step,
    sync::is_any_closed_early_question,
    table::{Step, WaitingKind, WaitingRow, one_line},
};

/// The walls that the session can name, each with what it is.
const WALLS: [(&str, &str); 6] = [
    ("login", "an account has to sign in"),
    (
        "money",
        "money, or a limit that the operator set, is used up: a quota that renews is none",
    ),
    ("access", "an account lacks a right"),
    ("approval", "the project requires a person's approval"),
    ("person", "the work is a person's own"),
    ("order", "the operator's words keep it for the operator"),
];
const WALL: &str = "Wall (";
pub(super) const ENTRY: &str = "decided alone ";
/// How the why of a row begins that gives its step up.
pub const GIVEN_UP: &str = "given up: ";
/// How a question begins that waits for what passes by itself.
const PASSES: &str = "Passes by itself, no answer needed: ";
/// How a question begins about a call that the host, or a person, declined.
const DECLINED: &str = "The host, or a person, declined the call ";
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

/// What `why` says behind the wall it names, or all of it.
#[must_use]
pub fn words(why: &str) -> &str {
    let behind = why.find("): ").filter(|_| is_at_wall(why));
    behind.map_or(why, |at| &why[at + 3..])
}

/// Whether `why` is [`at_wall`]'s.
#[must_use]
pub fn is_at_wall(why: &str) -> bool {
    why.strip_prefix(WALL)
        .and_then(|rest| rest.split_once("): "))
        .is_some_and(|(wall, _)| WALLS.iter().any(|(name, _)| *name == wall))
}

/// The words of a question about the call `call`, which was declined for `what`. None of
/// them is the host's or the operator's.
#[must_use]
pub fn declined_call(call: &str, what: &str) -> String {
    format!(
        "{DECLINED}`{call}` for {what}. Allow that call, or make it yourself, then answer: larch goes on from there"
    )
}

/// Whether `why` is [`declined_call`]'s, at its wall.
#[must_use]
pub fn is_declined(why: &str) -> bool {
    is_at_wall(why) && words(why).starts_with(DECLINED)
}

/// Why a step is given up whose owner's call `call` was declined in two sessions.
#[must_use]
pub fn declined_again(call: &str) -> String {
    format!("{DECLINED}`{call}` of its owner in two sessions")
}

/// Whether `row` gives its step up for [`declined_again`].
#[must_use]
pub fn is_declined_again(row: &WaitingRow) -> bool {
    given_up(row).is_some_and(|why| why.starts_with(DECLINED))
}

/// The words of a question that waits for what passes by itself.
#[must_use]
pub fn passing(why: &str) -> String {
    format!("{PASSES}{}", one_line(why))
}

/// Whether `why` is [`passing`]'s.
#[must_use]
pub fn is_passing(why: &str) -> bool {
    why.starts_with(PASSES)
}

/// How much of a row's `why` says what becomes of it, and nothing of what it is about:
/// the epic shows that much also where it withholds the words.
#[must_use]
pub fn head(why: &str) -> usize {
    if is_at_wall(why) {
        return why.find("): ").map_or(0, |at| at + 3);
    }
    if is_any_closed_early_question(why.strip_prefix(GIVEN_UP).unwrap_or_default()) {
        return why.len();
    }
    let heads = [PASSES, GIVEN_UP].into_iter();
    heads
        .filter(|head| why.starts_with(head))
        .map(str::len)
        .sum()
}

/// What names the question `reference` in a record of a step: with all that it `holds`
/// where that is more than one, since the words may then be of another one's project.
#[must_use]
pub fn of_question(reference: &str, holds: &[String]) -> String {
    if holds.len() < 2 {
        return format!("({reference})");
    }
    format!("({reference} of {})", holds.join(","))
}

/// The entries in `text`, a note or a log, for the decision on the question `reference`.
pub fn entries_of<'a>(text: &'a str, reference: &'a str) -> impl Iterator<Item = &'a str> {
    let is_of = move |part: &&str| {
        let head = entry_head(part).map_or("", |at| &part[..at]);
        let named = head.split_once(" (").map_or("", |(_, named)| named);
        named.split([' ', ')']).next() == Some(reference)
    };
    text.lines()
        .flat_map(|line| line.split("; "))
        .map(|part| part.find(ENTRY).map_or(part, |at| &part[at..]).trim())
        .filter(is_of)
}

/// The steps that the question of the record `text` held, where it held several.
pub fn steps_of(text: &str) -> impl Iterator<Item = &str> {
    let rest = text.strip_prefix(GIVEN_UP).or_else(|| {
        let rest = text.strip_prefix(ENTRY)?;
        Some(
            rest.trim_start_matches(|it: char| it.is_ascii_digit())
                .trim_start(),
        )
    });
    let named = rest
        .and_then(|rest| rest.strip_prefix("(q"))
        .and_then(|rest| rest.split_once(')'))
        .and_then(|(named, _)| named.split_once(" of "));
    named.into_iter().flat_map(|(_, steps)| steps.split(','))
}

/// How much of the entry `part` is its number and question; `None` for any other part.
#[must_use]
pub fn entry_head(part: &str) -> Option<usize> {
    let rest = part.strip_prefix(ENTRY)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let at = rest.find(": ").filter(|_| digits > 0)?;
    let of = &rest[digits..at];
    let is_named = |of: &str| {
        let (reference, steps) = of.split_once(" of ").unwrap_or((of, "-"));
        is_token(reference) && steps.split(',').all(|step| step == "-" || is_token(step))
    };
    let named = of.strip_prefix(" (").and_then(|of| of.strip_suffix(')'));
    (of.is_empty() || named.is_some_and(is_named)).then_some(ENTRY.len() + at + 2)
}

/// Whether the entry `part` is the decision on the question `of`, as [`of_question`] names
/// it. What its reason quotes says nothing.
#[must_use]
pub fn is_entry_of(part: &str, of: &str) -> bool {
    entry_head(part).is_some_and(|at| part[..at].ends_with(&format!(" {of}: ")))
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

/// The words that tell what was `asked`, the same for a stop of a skill that comes back
/// under another request.
fn about(asked: &str) -> String {
    let words = one_line(&skill_step::any_stop(asked))
        .replace(';', ",")
        .replace('"', "'");
    words.chars().take(ABOUT).collect()
}

/// The entry for the run's decision `choice` on what was `asked`.
///
/// It is the one after `had`: its number keeps one that says the same apart. `of` is
/// [`of_question`], or empty. `None` when `had` has it, since a call that was cut off is
/// made again: a question is decided once, and what was open of a step not twice in a row
/// in the same words.
#[must_use]
pub fn entry<'a>(
    had: impl Iterator<Item = &'a str>,
    of: &str,
    (asked, choice, why): (&str, &str, &str),
) -> Option<String> {
    let had: Vec<&str> = had.collect();
    let words = |text: &str| one_line(text).replace(';', ",");
    let said = format!(
        ": \"{}\" {}. Why: {}",
        about(asked),
        words(choice).trim_end_matches('.'),
        words(why)
    );
    let is_there = if of.is_empty() {
        had.last().is_some_and(|last| last.ends_with(&said))
    } else {
        had.iter().any(|one| is_entry_of(one, of))
    };
    let gap = if of.is_empty() { "" } else { " " };
    (!is_there).then(|| format!("{ENTRY}{}{gap}{of}{said}", had.len() + 1))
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
            let of = of_question(&format!("q{had}"), &[]);
            let said = (asked, "It is; s1 does it.", "the plan; 2");
            let had = entries(&step.note);
            let made = entry(had, &of, said).expect("a new one");
            // A call that was cut off is made again, and adds nothing.
            step.note = with_note(&step.note, &made);
            assert_eq!(entry(entries(&step.note), &of, said), None);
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

    /// The stop of a skill names its request, so a stop that comes back has another one.
    #[test]
    fn a_stop_that_comes_back_shows_the_decision_before() {
        let stop = |request: &str, why: &str| format!("skill stopped ({request}): {why}");
        // Longer than an entry keeps of it.
        let why = "two targets are left ".repeat(20);
        let said = (&*stop("a.9", &why), "Go on without them", "they are empty");
        let first = entry(std::iter::empty(), "(q1)", said).expect("an entry");
        let had = || std::iter::once(first.as_str());
        assert_eq!(earlier(had(), &stop("a.10", &why)).count(), 1, "{first}");
        assert_eq!(earlier(had(), &stop("a.10", "a conflict")).count(), 0);
    }

    /// What a reason quotes is no decision on another question, and free words that begin
    /// as an entry are none.
    #[test]
    fn only_the_head_of_an_entry_names_its_question() {
        let said = ("Which?", "one", "See (q2): it is open");
        let first = entry(std::iter::empty(), "(q1)", said).expect("the first");
        let had = || std::iter::once(first.as_str());
        assert!(entry(had(), "(q2)", said).is_some());
        assert_eq!(entry(had(), "(q1)", said), None);
        for words in ["1 private client: x", "1 (q1) client: x", "1 (a client): x"] {
            assert_eq!(entry_head(&format!("{ENTRY}{words}")), None, "{words}");
        }
    }

    #[test]
    fn a_record_tells_its_question_and_its_steps() {
        let holds = ["s1".to_owned(), "s2".to_owned()];
        let of = of_question("q7", &holds);
        let made = entry(std::iter::empty(), &of, ("a: b?", "c", "d")).expect("an entry");
        assert!(
            made.starts_with("decided alone 1 (q7 of s1,s2): \"a: b?\""),
            "{made}"
        );
        assert!(steps_of(&made).eq(["s1", "s2"]));
        assert!(steps_of(&given_up_for(&format!("{of} x"))).eq(["s1", "s2"]));
        assert_eq!(steps_of("given up: s1 of s2").count(), 0);
        let head = entry_head(&made).expect("its head");
        assert_eq!(&made[..head], "decided alone 1 (q7 of s1,s2): ");
        assert_eq!(entry_head("decided alone by nobody: x"), None);
        let wall = at_wall("login", "x: y").expect("a wall");
        for (why, shown) in [
            (wall, "Wall (login): "),
            (passing("x"), PASSES),
            (given_up_for("x"), GIVEN_UP),
            ("Which?".to_owned(), ""),
        ] {
            assert_eq!(&why[..super::head(&why)], shown);
        }
    }

    #[test]
    fn the_pauses_grow_and_never_end() {
        let all: Vec<i64> = (0..100).map(pause).collect();
        assert!(all.is_sorted());
        assert_eq!((all[0], all[99]), (600, 4 * 3600));
    }
}
