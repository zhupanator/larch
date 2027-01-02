//! How a change is divided among the searches of one reviewer (#10762).
//!
//! One search finds about as much in a large change as in a middling one. So from
//! [`DIVIDED_FROM`] changed lines on, the frontier reviewer makes one search for
//! each part. A part is some of the changed files: every search reads the whole
//! change, and answers for its own files and what they reach.

use super::subject::{Assignment, distinct, filled};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt::Write as _};

/// The changed lines, added and removed, from which on a change is divided.
pub const DIVIDED_FROM: usize = 1_500;
/// About how many changed lines one part has.
pub const PART: usize = 1_000;

/// The assignment of a reviewer that searches the whole change.
pub const WHOLE: &str = "whole";
/// That of one that searches only what changed since the first round.
pub const SINCE: &str = "since";
/// How the assignments of the parts of each begin.
const PARTS: [&str; 2] = ["part-", "since-"];

/// A changed file, in the round's change `change`, counted from 1.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub change: usize,
    pub path: String,
}

/// The size of a change, and its parts.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Division {
    /// The lines it adds and removes.
    pub lines: usize,
    /// None where it is searched as a whole. Else every changed file is in one.
    pub parts: Vec<Vec<File>>,
}

impl Division {
    /// Divide a change of `files`, each with the lines that it adds and removes.
    ///
    /// The files keep the order of their paths, so neighbours stay together. Each goes to
    /// the part that its middle line lies in, and one without lines to its neighbour's. A
    /// file is never cut: a huge one leaves fewer parts, and alone it is no division.
    #[must_use]
    pub fn of(mut files: Vec<(File, usize)>) -> Self {
        files.sort();
        let lines = files.iter().map(|(_, lines)| lines).sum();
        let undivided = Self {
            lines,
            parts: Vec::new(),
        };
        if lines < DIVIDED_FROM {
            return undivided;
        }
        let count = ((lines + PART / 2) / PART).max(2);
        let mut parts = vec![Vec::new(); count];
        let (mut before, mut at) = (0, None);
        // Those before the first file with lines go with it.
        let mut waiting = Vec::new();
        for (file, own) in files {
            if own > 0 {
                at = Some((2 * before + own) * count / (2 * lines));
                before += own;
            }
            match at {
                None => waiting.push(file),
                Some(at) => {
                    parts[at].append(&mut waiting);
                    parts[at].push(file);
                }
            }
        }
        parts.retain(|part| !part.is_empty());
        if parts.len() < 2 {
            return undivided;
        }
        Self { lines, parts }
    }

    /// The searches of the reviewer among whom it is divided: one for each part, or the
    /// one that is called `whole`, [`WHOLE`] or [`SINCE`].
    ///
    /// # Errors
    /// None that a test doesn't show to be impossible.
    pub fn assignments(&self, whole: &str) -> Result<Vec<Assignment>, String> {
        if self.parts.is_empty() {
            return Ok(vec![Assignment::new(whole)?]);
        }
        let [of_all, of_late] = PARTS;
        let name = if whole == SINCE { of_late } else { of_all };
        let count = self.parts.len();
        (1..=count)
            .map(|part| Assignment::new(&format!("{name}{part}-of-{count}")))
            .collect()
    }

    /// What the search `assignment` is told of its part, empty for the whole.
    #[must_use]
    pub fn told(&self, assignment: &Assignment) -> String {
        let part = part_of(assignment).and_then(|(part, _)| self.parts.get(part.checked_sub(1)?));
        let Some(part) = part else {
            return String::new();
        };
        let mut text = format!(
            "## Your part\n\nWhat is searched has {} changed lines and is divided by files among {} searches, which are made at the same time. You have all of it, and search these files of it, every one:\n\n",
            self.lines,
            self.parts.len()
        );
        let several = self.parts.iter().flatten().any(|file| file.change > 1);
        for file in part {
            let _ = write!(text, "- `{}`", file.path);
            if several {
                let _ = write!(text, " of change {}", file.change);
            }
            text.push('\n');
        }
        text.push_str("\nFollow their callers, and whatever reads what they write, outside them too: in the other files and in unchanged code. A defect that you find there counts as one in your files. The other searches have the rest of the files, so don't go through those.");
        text
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.parts.len() == 1 || self.parts.iter().any(Vec::is_empty) {
            return Err("a change is divided into one part, or has an empty one".to_owned());
        }
        let files = || self.parts.iter().flatten();
        distinct("a file of a part", files())?;
        files().try_for_each(|file| filled("a file of a part", "path", &file.path))
    }
}

/// Which part `assignment` is, and of how many, `None` where it is no part.
fn part_of(assignment: &Assignment) -> Option<(usize, usize)> {
    let name = assignment.as_str();
    let (part, count) = (PARTS.iter().find_map(|it| name.strip_prefix(it))?).split_once("-of-")?;
    Some((part.parse().ok()?, count.parse().ok()?))
}

/// The parts that are missing among the answered searches `answered` of one reviewer,
/// by the number of parts that their names give.
pub fn unsearched<'a>(answered: impl Iterator<Item = &'a Assignment>) -> Vec<usize> {
    let found: Vec<(usize, usize)> = answered.filter_map(part_of).collect();
    let has: BTreeSet<usize> = found.iter().map(|(part, _)| *part).collect();
    let count = found.iter().map(|(_, count)| *count).max().unwrap_or(0);
    (1..=count).filter(|part| !has.contains(part)).collect()
}

/// What the author of a plan or of a push is told of its `lines`, `None` for a smaller one.
#[must_use]
pub fn warning(lines: usize) -> Option<String> {
    (lines >= DIVIDED_FROM).then(|| {
        format!(
            "{lines} changed lines: from {DIVIDED_FROM} on a review finds a smaller share of the defects, also in parts. Where it falls into changes that are right by themselves, split it. Nothing is refused"
        )
    })
}

#[cfg(test)]
mod division_tests {
    use super::*;

    fn file(path: &str) -> File {
        File {
            change: 1,
            path: path.to_owned(),
        }
    }

    fn divided(files: &[(&str, usize)]) -> Vec<Vec<String>> {
        let all = files.iter().map(|(path, lines)| (file(path), *lines));
        let division = Division::of(all.collect());
        division.check().expect("a division");
        assert_eq!(
            division.lines,
            files.iter().map(|(_, lines)| lines).sum::<usize>()
        );
        let names = |part: &Vec<File>| part.iter().map(|it| it.path.clone()).collect();
        division.parts.iter().map(names).collect()
    }

    #[test]
    fn a_change_is_divided_from_the_limit_on() {
        assert_eq!(divided(&[("a", 1_000), ("b", 499)]), [[""; 0]; 0]);
        assert_eq!(divided(&[("a", 1_000), ("b", 500)]), [["a"], ["b"]]);
        // The nearest whole number of parts.
        let hundreds: Vec<(String, usize)> = (0..34).map(|at| (format!("f{at:02}"), 100)).collect();
        let of = |count: usize| {
            let files: Vec<_> = (hundreds[..count].iter())
                .map(|(path, lines)| (path.as_str(), *lines))
                .collect();
            divided(&files).iter().map(Vec::len).collect::<Vec<_>>()
        };
        assert_eq!(of(34), [11, 12, 11]);
        assert_eq!(of(24), [12, 12]);
        assert_eq!(of(25).len(), 3);
    }

    /// Every path is in exactly one part, and neighbours stay together.
    #[test]
    fn each_path_has_one_part() {
        let files = [
            ("z/last", 700),
            ("a/binary", 0),
            ("a/first", 900),
            ("m/icon.png", 0),
            ("m/one", 40),
            ("m/two", 860),
            ("z/renamed", 0),
        ];
        let parts = divided(&files);
        assert_eq!(
            parts,
            [
                vec!["a/binary", "a/first", "m/icon.png"],
                vec!["m/one", "m/two"],
                vec!["z/last", "z/renamed"]
            ]
            .map(|part| part.into_iter().map(str::to_owned).collect::<Vec<_>>())
        );
    }

    #[test]
    fn a_huge_file_is_never_cut() {
        assert_eq!(divided(&[("only", 9_000)]), [[""; 0]; 0]);
        assert_eq!(divided(&[("a", 9_000), ("b", 0)]), [[""; 0]; 0]);
        let parts = divided(&[("a", 300), ("b", 9_000), ("c", 200)]);
        assert_eq!(parts, [["a"], ["b"], ["c"]]);
    }

    #[test]
    fn each_part_is_a_search_with_its_own_files() {
        let whole = Division::default();
        let all = whole.assignments(WHOLE).expect("assignments");
        assert_eq!(all[0].as_str(), WHOLE);
        assert_eq!(whole.told(&all[0]), "");

        let mut other = file("b");
        other.change = 2;
        let division = Division::of(vec![(file("a"), 800), (other, 800)]);
        let all = division.assignments(WHOLE).expect("assignments");
        let names: Vec<&str> = all.iter().map(Assignment::as_str).collect();
        assert_eq!(names, ["part-1-of-2", "part-2-of-2"]);
        let told = division.told(&all[1]);
        assert!(told.contains("- `b` of change 2\n") && !told.contains("- `a`"));
        assert!(told.contains("1600 changed lines"), "{told}");

        let late = division.assignments(SINCE).expect("assignments");
        assert_eq!(late[1].as_str(), "since-2-of-2");
        assert!(division.told(&late[1]).contains("- `b` of change 2\n"));
        assert_eq!(unsearched(late[1..].iter()), [1]);
        let late = whole.assignments(SINCE).expect("assignments");
        assert_eq!((late.len(), late[0].as_str()), (1, SINCE));

        assert_eq!(unsearched(all.iter()), [0; 0]);
        assert_eq!(unsearched(all[1..].iter()), [1]);
        assert_eq!(unsearched(std::iter::empty()), [0; 0]);
    }

    #[test]
    fn a_large_change_is_warned_of() {
        assert_eq!(warning(1_499), None);
        assert!(warning(1_500).is_some_and(|it| it.starts_with("1500 changed lines")));
    }
}
