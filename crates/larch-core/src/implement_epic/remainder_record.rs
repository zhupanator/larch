//! Where a child's step says what its review left (#9556).
//!
//! The note of its row names the file on its PR, with the digest of each part.
//! The row is in the epic's state, so a new session knows which file there has
//! to be, how many parts it has, and that none was changed.

use super::{
    lift::{note_parts, note_without, with_note},
    publishing::Kind,
    table::Step,
};
use crate::{review_engine::remainder::file_name, text::is_sha256_hex};

const ENTRY: &str = "review left ";

/// The file that a step names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Named {
    /// The review's last round.
    pub round: u32,
    /// The digest of each part's text, in order.
    pub digests: Vec<String>,
}

impl Named {
    /// Each part's name and digest.
    pub fn parts(&self) -> impl Iterator<Item = (String, &str)> {
        (1..)
            .zip(&self.digests)
            .map(|(part, digest)| (file_name(self.round, part), digest.as_str()))
    }

    /// `<file>:<digest>[+<digest>...]`, as a landing's record has it, whose
    /// lists have commas.
    #[must_use]
    pub fn reference(&self) -> String {
        format!("{}:{}", file_name(self.round, 1), self.digests.join("+"))
    }
}

fn entry(part: &str) -> Option<Named> {
    let (file, digests) = part.strip_prefix(ENTRY)?.split_once(':')?;
    let Some(Kind::Remainder(round)) = Kind::of(file) else {
        return None;
    };
    let digests: Vec<String> = digests.split('+').map(str::to_owned).collect();
    let whole = file == file_name(round, 1) && digests.iter().all(|it| is_sha256_hex(it));
    whole.then_some(Named { round, digests })
}

/// Whether `part` of a note is such an entry.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    entry(part).is_some()
}

/// `note` naming the file `named`, in place of any that it named before.
#[must_use]
pub fn noted(note: &str, named: &Named) -> String {
    let note = note_without(note, |part| entry(part).is_some());
    with_note(&note, &format!("{ENTRY}{}", named.reference()))
}

/// `note` without the file that it names, which the review itself puts there.
#[must_use]
pub fn without(note: &str) -> String {
    note_without(note, |part| entry(part).is_some())
}

/// The file that `step` names. `None` says that no such file is on record,
/// never that its review left nothing.
#[must_use]
pub fn of(step: &Step) -> Option<Named> {
    note_parts(&step.note).find_map(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::StepKind;

    #[test]
    fn a_step_names_its_last_file_beside_its_other_notes() {
        let mut step = Step::new("s1", StepKind::Issue, None);
        assert_eq!(of(&step), None);
        let named = |round, digits: &[&str]| Named {
            round,
            digests: digits.iter().map(|it| it.repeat(32)).collect(),
        };
        let (one, two) = (named(2, &["1a"]), named(3, &["2b", "3c"]));
        step.note = noted("CI was late; it is green", &one);
        assert_eq!(of(&step), Some(one));
        step.note = noted(&step.note, &two);
        assert_eq!(of(&step), Some(two.clone()));
        let files: Vec<String> = two.parts().map(|(file, _)| file).collect();
        assert_eq!(files, ["review-remainder-3.md", "review-remainder-3-2.md"]);
        assert!(step.note.starts_with("CI was late; it is green"));
        assert_eq!(step.note.matches(ENTRY).count(), 1);
        assert_eq!(without(&step.note), "CI was late; it is green");
        for other in [
            "review left review-remainder-3.md soon",
            "review left review-remainder-3.md:1a",
            "review left notes.md:1a",
        ] {
            step.note = other.to_owned();
            assert_eq!(of(&step), None, "{other}");
        }
    }
}
