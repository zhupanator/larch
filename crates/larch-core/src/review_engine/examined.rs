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

/// One assigned thing, and what the answer says of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Looked {
    pub what: Obligation,
    pub result: Examined,
}

/// The form of the part, as the brief shows it.
#[must_use]
pub fn form() -> String {
    format!(
        "{HEADING}\n1: holds\ncode <tree>/<file>:<line>: <what it shows>\ntest <tree>/<file>:<line>: <what it shows>\n2: broken, finding 1\ncode <tree>/<file>:<line>: <what it shows>\n3: void\ncontract <issue or file>: <why nothing of it is demanded any more>\n4: unseen\n<where you looked, and what was missing>\n"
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
            Some([one]) => one.result(findings),
            Some(_) => Err("the answer speaks of it more than once".to_owned()),
        };
        Looked {
            what: what.clone(),
            result: result.unwrap_or_else(|why| Examined::No { why }),
        }
    };
    (1..).zip(owes).map(one).collect()
}

impl Said<'_> {
    /// The error says why it counts as not examined.
    fn result(&self, findings: usize) -> Result<Examined, String> {
        let evidence: Vec<_> = self.lines.iter().filter_map(|line| piece(line)).collect();
        let has = |kind| evidence.iter().any(|it| it.kind == kind);
        let finding = self.word.strip_prefix("broken, finding ");
        let lacks = if self.word == "holds" {
            // Without a test nothing shows that it holds.
            [(EvidenceKind::Code, "code"), (EvidenceKind::Test, "test")]
                .into_iter()
                .find(|(kind, _)| !has(*kind))
                .map(|(_, word)| format!("a `{word}` line"))
        } else if let Some(finding) = finding {
            let number = finding.trim().parse::<usize>();
            if number.is_ok_and(|it| (1..=findings).contains(&it)) {
                evidence.is_empty().then(|| "evidence".to_owned())
            } else {
                Some("a finding of the answer".to_owned())
            }
        } else if self.word == "void" {
            evidence.is_empty().then(|| "evidence".to_owned())
        } else if self.word == "unseen" {
            let why = self.lines.join(" ").trim().to_owned();
            return Err(if why.is_empty() {
                "it was not seen, and the answer doesn't say why".to_owned()
            } else {
                why
            });
        } else {
            return Err("the answer doesn't say how it stands".to_owned());
        };
        match lacks {
            None => Ok(Examined::Yes { evidence }),
            Some(what) => Err(format!(
                "the answer says `{}` of it without {what}",
                self.word
            )),
        }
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
            "1: holds\n{CODE}\n- {TEST}\n\n2: broken, finding 1\n{CODE}\n3: void\ncontract a/app#2: a later child took it back\n4: unseen\nI looked in src/\nand tests/ is missing"
        );
        assert_eq!(
            said(&whole, 5),
            [
                Ok(2),
                Ok(1),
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
            format!("1: broken\n{CODE}"),
            format!("1: broken, finding 2\n{CODE}"),
            "1: void".to_owned(),
            "1: unseen".to_owned(),
            format!("1: fine\n{CODE}\n{TEST}"),
            format!("1: holds\n{CODE}\n{TEST}\n1: unseen\nno"),
        ] {
            assert!(said(&bad, 1)[0].is_err(), "{bad}");
        }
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
