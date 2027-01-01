//! What a finder of an epic says of each thing that it was assigned (#9564): the
//! part `## Examined` of its answer.
//!
//! A whole answer isn't refused for one thing that it leaves out: that one counts
//! as not examined, and the caller has it looked at again.

use super::{
    claims::Examined,
    repairs::piece,
    subject::{EvidenceKind, Obligation, distinct},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The heading of the part.
pub const HEADING: &str = "## Examined";

/// The reference of what was looked for and isn't there.
pub const NONE: &str = "none";

/// Where the material has what each landed PR says of itself.
pub const DESCRIPTIONS: &str = "epic/changes/";
/// Where the review of an epic reads the text of each issue.
pub const SOURCES: &str = "epic/sources/";

const BROKEN: &str = "broken, finding ";

/// One assigned thing, and what the answer says of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Looked {
    pub what: Obligation,
    pub result: Examined,
    /// The finding of the answer that says why it doesn't hold, also where the
    /// evidence for having examined it is wanting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<u32>,
}

/// The form of the part, as the brief shows it.
#[must_use]
pub fn form() -> String {
    format!(
        "{HEADING}\n1: holds\ncode <tree>/<file>:<line>: <what it shows>\ntest <tree>/<file>:<line>: <what it shows>\n2: broken, finding 1\ncode <tree>/<file>:<line>: <what it shows>\ntest none: <where you looked for one>\n3: void\ncontract <issue or file>: <why nothing of it is demanded any more>\n4: unseen\n<where you looked, and what was missing>\n"
    )
}

/// What is said below one number.
#[derive(Default)]
struct Said<'a> {
    word: &'a str,
    lines: Vec<&'a str>,
}

/// What `lines`, those below [`HEADING`], say of each of `owes`, which the brief
/// numbered from 1. The answer has `findings` findings.
#[must_use]
pub fn read(lines: &[&str], owes: &[Obligation], findings: usize) -> Vec<Looked> {
    let mut said: BTreeMap<usize, Vec<Said<'_>>> = BTreeMap::new();
    let mut last = None;
    for line in lines {
        let line = line.trim().trim_start_matches("- ");
        let numbered = line
            .split_once(':')
            .and_then(|(number, word)| Some((number.trim().parse::<usize>().ok()?, word)));
        if let Some((number, word)) = numbered {
            let all = said.entry(number).or_default();
            all.push(Said {
                word: word.trim(),
                lines: Vec::new(),
            });
            last = Some(number);
        } else if let Some(one) = last.and_then(|it| said.get_mut(&it)?.last_mut()) {
            one.lines.push(line);
        }
    }
    let one = |(number, what): (usize, &Obligation)| {
        let result = match said.get(&number).map(Vec::as_slice) {
            None => Err("the answer says nothing of it".to_owned()),
            Some([one]) => one.result(findings, matches!(what, Obligation::Carried(_))),
            Some(_) => Err("the answer speaks of it more than once".to_owned()),
        };
        let finding = match said.get(&number).map(Vec::as_slice) {
            Some([one]) => one.finding(findings),
            _ => None,
        };
        Looked {
            what: what.clone(),
            result: result.unwrap_or_else(|why| Examined::No { why }),
            finding,
        }
    };
    (1..).zip(owes).map(one).collect()
}

impl Said<'_> {
    /// The finding that it names.
    fn finding(&self, findings: usize) -> Option<u32> {
        let number = self.word.strip_prefix(BROKEN)?.trim().parse().ok()?;
        (1..=findings)
            .contains(&number)
            .then(|| u32::try_from(number).ok())?
    }

    /// The error says why the thing counts as not examined.
    ///
    /// The evidence shows by itself that code and tests were examined, so nothing
    /// hangs on what a judge makes of the finding. An item that was `handed_on` can be
    /// about what a PR says of itself, and no code or test shows that.
    fn result(&self, findings: usize, handed_on: bool) -> Result<Examined, String> {
        let word = self.word;
        let evidence: Vec<_> = self.lines.iter().filter_map(|line| piece(line)).collect();
        let without = |what: &str| format!("the answer says `{word}` of it without {what}");
        let has = |kind, none: bool| {
            let mut own = evidence.iter().filter(|it| it.kind == kind);
            own.any(|it| none || it.reference != NONE)
        };
        let both = |none| {
            for (kind, what) in [
                (EvidenceKind::Code, "a `code` line"),
                (EvidenceKind::Test, "a `test` line"),
            ] {
                if !has(kind, none) {
                    return Err(without(what));
                }
            }
            Ok(())
        };
        let is_told = |it: &super::subject::Evidence| {
            it.kind == EvidenceKind::Contract && it.reference.starts_with(DESCRIPTIONS)
        };
        if word == "holds" {
            if !(handed_on && evidence.iter().any(is_told)) {
                both(false)?;
            }
        } else if word.starts_with(BROKEN) {
            if self.finding(findings).is_none() {
                return Err(without("a finding of the answer"));
            }
            both(true)?;
        } else if word == "void" {
            if evidence.iter().all(|it| it.reference == NONE) {
                return Err(without("evidence"));
            }
        } else if word == "unseen" {
            let why = self.lines.join(" ").trim().to_owned();
            return Err(if why.is_empty() {
                "it was not seen, and the answer doesn't say why".to_owned()
            } else {
                why
            });
        } else {
            return Err("the answer doesn't say how it stands".to_owned());
        }
        Ok(Examined::Yes { evidence })
    }
}

/// Refuse `all` when one thing is there twice.
pub(super) fn check(all: &[Looked]) -> Result<(), String> {
    distinct("an assigned thing", all.iter().map(|it| &it.what))?;
    all.iter().try_for_each(|it| it.what.check())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owes(count: usize) -> Vec<Obligation> {
        (1..=count)
            .map(|it| Obligation::Interface(format!("i{it}")))
            .collect()
    }

    fn said(text: &str, count: usize) -> Vec<Result<usize, String>> {
        let lines: Vec<&str> = text.lines().collect();
        let all = read(&lines, &owes(count), 1);
        assert_eq!(all.len(), count);
        all.into_iter()
            .map(|it| match it.result {
                Examined::Yes { evidence } => Ok(evidence.len()),
                Examined::No { why } => Err(why),
            })
            .collect()
    }

    const CODE: &str = "code a~app@main/src/a.rs:1: it refuses";
    const TEST: &str = "test a~app@main/tests/a.rs:1-9: it is refused";

    #[test]
    fn a_claim_needs_its_evidence() {
        let whole = format!(
            "1: holds\n{CODE}\n- {TEST}\n\n2: broken, finding 1\n{CODE}\ntest none: nothing in tests/ names it\n3: void\ncontract a/app#2: a later child took it back\n4: unseen\nI looked in src/\nand tests/ is missing"
        );
        assert_eq!(
            said(&whole, 5),
            [
                Ok(2),
                Ok(2),
                Ok(1),
                Err("I looked in src/ and tests/ is missing".to_owned()),
                Err("the answer says nothing of it".to_owned()),
            ]
        );
        for bad in [
            format!("1: holds\n{CODE}"),
            format!("1: holds\n{TEST}"),
            "1: holds\ncode it is there".to_owned(),
            "1: broken, finding 1".to_owned(),
            format!("1: broken\n{CODE}\n{TEST}"),
            format!("1: broken, finding 1\n{CODE}"),
            format!("1: holds\n{CODE}\ntest none: nothing there"),
            format!("1: broken, finding 2\n{CODE}\n{TEST}"),
            "1: void".to_owned(),
            "1: void\ntest none: I looked in tests/".to_owned(),
            "1: unseen".to_owned(),
            format!("1: fine\n{CODE}\n{TEST}"),
            format!("1: holds\n{CODE}\n{TEST}\n1: unseen\nno"),
        ] {
            assert!(said(&bad, 1)[0].is_err(), "{bad}");
        }
    }

    /// What a landed PR says of itself shows no more than what an item that was handed on
    /// asks about it.
    #[test]
    fn a_pr_says_only_what_it_says_of_itself() {
        let told = "1: holds\ncontract epic/changes/a~app+11.md:3: it says so";
        let lines: Vec<&str> = told.lines().collect();
        let is_read = |what: Obligation, lines: &[&str]| {
            let all = read(lines, &[what], 0);
            matches!(all[0].result, Examined::Yes { .. })
        };
        let item =
            || Obligation::Carried(super::super::subject::ItemId::new("x").expect("an item"));
        assert!(is_read(item(), &lines));
        assert!(!is_read(Obligation::Interface("run".to_owned()), &lines));
        assert!(!is_read(
            item(),
            &["1: holds", "contract a/app#2: it says so"]
        ));
    }

    /// The form that the brief shows is one that is read.
    #[test]
    fn the_form_is_read() {
        let form = form();
        let lines = form.strip_prefix(HEADING).expect("the heading");
        let all = said(lines, 4);
        assert_eq!(all.iter().filter(|it| it.is_ok()).count(), 3, "{all:?}");
    }
}
