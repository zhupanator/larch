//! The independent filter of a review's new findings (#9990): the claims it
//! merges, the judge's answer it reads, and where each decision goes.
//!
//! A judge gets opaque ids and the claims alone. Who raised a claim, and as
//! which finding, stays in the [`Inventory`], which the caller never puts in
//! the judge's brief: [`Inventory::blinded`] is all of it a judge may see.

pub mod measure;
pub mod record;

use crate::review_engine::decision::read_verdicts;
pub use crate::review_engine::decision::{Decision, Route, Subject, Verdict};
use std::collections::BTreeMap;

/// The instruction for the new findings of a change.
pub const CHANGE_BRIEF: &str = include_str!("../../../../skills/shared/review/sort.md");
/// The instruction for claims about existing code.
pub const EXISTING_BRIEF: &str = include_str!("../../../../skills/shared/review/sort-existing.md");

/// One finding as its finder raised it, its severity left out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Raised {
    pub finder: String,
    pub number: u32,
    pub title: String,
    pub text: String,
}

/// Equal findings as one claim, with every finding it came from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    pub id: String,
    pub title: String,
    /// The finders' different texts, each once.
    pub texts: Vec<String>,
    /// The finder and number of each finding, in the order given.
    pub from: Vec<(String, u32)>,
}

/// The claims one judge decides together.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Inventory {
    pub claims: Vec<Claim>,
}

/// What makes two findings equal: the same place and the same title, only its
/// case and spaces evened out. `x < 0` and `x > 0` are two defects, and
/// different words may be a different failure mechanism, so they stay two
/// claims, and the owner's triage still groups what survives.
fn key(title: &str, text: &str) -> (String, String) {
    let place = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let title: Vec<String> = title.split_whitespace().map(str::to_lowercase).collect();
    (place.to_owned(), title.join(" "))
}

impl Inventory {
    /// Merge equal findings, in the order of their first finder.
    #[must_use]
    pub fn collect(raised: &[Raised]) -> Self {
        let mut claims: Vec<Claim> = Vec::new();
        let mut places: BTreeMap<(String, String), usize> = BTreeMap::new();
        for finding in raised {
            let from = (finding.finder.clone(), finding.number);
            let text = finding.text.trim().to_owned();
            let at = *places
                .entry(key(&finding.title, &finding.text))
                .or_insert(claims.len());
            if let Some(claim) = claims.get_mut(at) {
                claim.from.push(from);
                if !claim.texts.contains(&text) {
                    claim.texts.push(text);
                }
                continue;
            }
            claims.push(Claim {
                id: format!("B{:03}", at + 1),
                title: finding.title.clone(),
                texts: vec![text],
                from: vec![from],
            });
        }
        Self { claims }
    }

    /// The claims as they are shown, to the judge or on stdout: a text ends
    /// where a private key's BEGIN mark stands in it (#10119). An older larch
    /// kept such answers. The claims' digest is of the whole texts.
    #[must_use]
    pub fn shown(&self) -> Self {
        let cut = |text: &String| {
            crate::private_key_line(text).map_or_else(
                || text.clone(),
                |line| {
                    let mut kept: Vec<&str> = text.split('\n').take(line - 1).collect();
                    kept.push("(cut at the BEGIN mark of a private key)");
                    kept.join("\n")
                },
            )
        };
        let claims = self.claims.iter().map(|claim| Claim {
            title: cut(&claim.title),
            // A key that begins in the title goes on in the text.
            texts: if crate::private_key_line(&claim.title).is_some() {
                Vec::new()
            } else {
                claim.texts.iter().map(cut).collect()
            },
            ..claim.clone()
        });
        Self {
            claims: claims.collect(),
        }
    }

    /// The claims as a judge reads them: no finder, finding number or grade.
    #[must_use]
    pub fn blinded(&self) -> String {
        self.claims
            .iter()
            .map(|claim| {
                format!(
                    "## {} {}\n\n{}\n",
                    claim.id,
                    claim.title,
                    claim.texts.join("\n\n")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Read a judge's whole answer: exactly one valid line a claim, and no other.
/// Blank lines are skipped.
///
/// # Errors
/// Every fault, `; `-separated. An answer with any fault decides nothing.
pub fn read_answer(
    inventory: &Inventory,
    subject: Subject,
    answer: &str,
) -> Result<Vec<Verdict>, String> {
    let ids: Vec<&str> = (inventory.claims.iter())
        .map(|claim| claim.id.as_str())
        .collect();
    read_verdicts(&ids, subject, answer)
}

#[cfg(test)]
mod tests;
