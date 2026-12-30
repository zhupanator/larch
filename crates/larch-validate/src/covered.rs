//! Whether a receipt covers the head of a pull request.
//!
//! It does when the head's tree has one, or when the head leads back to a
//! commit whose tree has one through nothing but clean merges of `main`.

use crate::git::{Checkout, Git};
use crate::pins::{GIVER, MERGES, PROOF_HEADS, VALIDATION};
use crate::sets::Tests;

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Covered(String),
    /// No receipt covers it. A validation of the head can give one.
    Missing(String),
    /// It can't merge, so no validation of it is of use.
    Conflict,
    /// `main` brings another validation, so the branch must be updated first.
    Outdated(String),
}

const UPDATE: &str = "main has another validation or workflow; update the branch";

/// Why `head` needs the validation of `main` at `base` before it merges, if it
/// does. One that conflicts can't merge.
pub fn outdated(git: &Git, head: &str, base: &str) -> Result<Option<&'static str>, String> {
    let Some(merged) = git.merged(base, head)? else {
        return Ok(None);
    };
    Ok(git.differs(head, &merged, VALIDATION)?.then_some(UPDATE))
}

/// Judge `head`, whose pull request goes to `main` at `base`. A draft is judged
/// like any other, since the checks that it gets stay when it becomes ready.
pub fn covered(git: &Git, head: &str, base: &str) -> Result<Answer, String> {
    let Some(merged) = git.merged(base, head)? else {
        return Ok(Answer::Conflict);
    };
    if git.differs(head, &merged, VALIDATION)? {
        return Ok(Answer::Outdated(UPDATE.to_owned()));
    }
    let mut commit = head.to_owned();
    for merges in 0..=MERGES {
        let tree = git.tree(&commit)?;
        // One of a smaller run says nothing of the tests that it left out.
        if let Some(receipt) = git.receipt(&tree, Tests::All)? {
            return Ok(Answer::Covered(format!(
                "the receipt of {receipt} covers it, {merges} clean merges of main later"
            )));
        }
        match before_clean_merge(git, &Checkout { commit, tree }, base)? {
            Ok(before) => commit = before,
            Err(why) => return Ok(Answer::Missing(why)),
        }
    }
    Ok(Answer::Missing(format!(
        "no receipt within {MERGES} merges of main"
    )))
}

/// Whether a receipt gives the nine checks to the pull requests of `branch`, and
/// not CI's own jobs. `base` is the tip of `main`.
pub fn by_receipt(git: &Git, base: &str, branch: &str) -> Result<bool, String> {
    if branch.starts_with(PROOF_HEADS) {
        return Ok(true);
    }
    match git.file(base, GIVER)?.as_deref().map(str::trim) {
        None | Some("ci") => Ok(false),
        Some("receipt") => Ok(true),
        Some(other) => Err(format!("{GIVER} says neither ci nor receipt: {other}")),
    }
}

/// The first parent of a clean merge of `main`, or why it is none.
fn before_clean_merge(
    git: &Git,
    merge: &Checkout,
    base: &str,
) -> Result<Result<String, String>, String> {
    let commit = &merge.commit;
    let parents = git.parents(commit)?;
    let [first, second] = parents.as_slice() else {
        return Ok(Err(format!("the tree of {commit} has no receipt")));
    };
    if !git.is_on_line_of(second, base)? {
        return Ok(Err(format!("{commit} merges something other than main")));
    }
    if git.merged(first, second)?.as_ref() != Some(&merge.tree) {
        return Ok(Err(format!("{commit} is no clean merge of main")));
    }
    if git.differs(first, commit, VALIDATION)? {
        return Ok(Err(format!(
            "{commit} brings another validation or workflow"
        )));
    }
    Ok(Ok(first.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::git::receipt_of;
    use std::path::Path;

    /// Object ids of the recorded facts: a digit, repeated.
    fn id(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// Commit 1 has a receipt and the tree a. Commit 2 merges 9 of main into it
    /// and has the tree b. Main is at 9. `change` alters one fact.
    fn judge(head: char, change: fn(&str) -> Option<(i32, String)>) -> Answer {
        let host = FakeHost::default();
        host.answers(move |line| {
            if let Some((code, text)) = change(line) {
                return Some((Some(code), text));
            }
            let receipt = receipt_of(&id('a'), Tests::All);
            let text = match line {
                _ if line.contains("ls-remote") && line.contains(&receipt) => {
                    format!("{}\t{receipt}\n", id('1'))
                }
                _ if line.contains(&format!("{}^{{tree}}", id('1'))) => id('a'),
                _ if line.contains("^{tree}") => id('b'),
                _ if line.contains("--format=%P") => format!("{} {}", id('1'), id('9')),
                _ if line.contains("merge-tree") => id('b'),
                _ if line.contains("--first-parent") => format!("{}\n{}", id('9'), id('8')),
                _ => String::new(),
            };
            Some((Some(0), text))
        });
        covered(&Git::new(&host, Path::new("/clone")), &id(head), &id('9')).expect("an answer")
    }

    #[test]
    fn a_receipt_counts_for_its_tree_and_through_a_clean_merge_of_main() {
        for head in ['1', '2'] {
            let answer = judge(head, |_| None);
            assert!(matches!(answer, Answer::Covered(_)), "{answer:?}");
        }
    }

    #[test]
    fn a_merge_with_anything_of_its_own_needs_its_own_receipt() {
        type Change = fn(&str) -> Option<(i32, String)>;
        let changes: [(&str, Change); 5] = [
            ("has no receipt", |line| {
                line.contains("--format=%P").then(|| (0, id('1')))
            }),
            ("has no receipt", |line| {
                let three = format!("{} {} {}", id('1'), id('9'), id('8'));
                line.contains("--format=%P").then_some((0, three))
            }),
            ("something other than main", |line| {
                line.contains("--first-parent").then(|| (0, id('7')))
            }),
            // Resolved by hand: git makes another tree of the two, or none.
            ("no clean merge", |line| {
                line.contains(&format!("{} {}", id('1'), id('9')))
                    .then(|| (0, id('c')))
            }),
            ("another validation", |line| {
                line.contains(&format!("diff --quiet {} {}", id('1'), id('2')))
                    .then(|| (1, String::new()))
            }),
        ];
        for (expected, change) in changes {
            let answer = judge('2', change);
            assert!(
                matches!(&answer, Answer::Missing(why) if why.contains(expected)),
                "{expected}: {answer:?}"
            );
        }
    }

    #[test]
    fn a_conflict_with_main_is_not_covered() {
        let answer = judge('1', |line| {
            line.contains("merge-tree").then(|| (1, id('b')))
        });
        assert_eq!(answer, Answer::Conflict);
    }

    #[test]
    fn another_validation_on_main_asks_for_an_update() {
        let change = |line: &str| {
            line.contains(&format!("diff --quiet {} {}", id('1'), id('b')))
                .then(|| (1, String::new()))
        };
        assert!(matches!(judge('1', change), Answer::Outdated(_)));
    }

    #[test]
    fn main_alone_says_who_gives_the_checks() {
        for (listed, text, expected) in [
            ("", "", Some(false)),
            ("a file", "ci\n", Some(false)),
            ("a file", "receipt\n", Some(true)),
            ("a file", "", None),
            ("a file", "receipts", None),
        ] {
            let host = FakeHost::default();
            host.answers(move |line| {
                let text = match line {
                    _ if line.contains(&format!("ls-tree {}", id('9'))) => listed.to_owned(),
                    _ if line.contains(&format!("show {}:{GIVER}", id('9'))) => text.to_owned(),
                    _ => panic!("{line}"),
                };
                Some((Some(0), text))
            });
            let git = Git::new(&host, Path::new("/clone"));
            let told = by_receipt(&git, &id('9'), "7-feature");
            assert_eq!(told.ok(), expected, "{text}");
            let proof = by_receipt(&git, &id('9'), "receipt-proof/x");
            assert_eq!(proof, Ok(true), "{text}");
        }
    }
}
