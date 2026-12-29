//! The independent filter of a review's new findings (#9990): the claims it
//! merges, the judge's answer it reads, and where each decision goes.
//!
//! A judge gets opaque ids and the claims alone. Who raised a claim, and as
//! which finding, stays in the [`Inventory`], which the caller never puts in
//! the judge's brief: [`Inventory::blinded`] is all of it a judge may see.

pub mod measure;
pub mod record;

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

/// Which decisions a judge may give.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Subject {
    /// The new findings of a change.
    Change,
    /// Claims about existing code: no `requirement`, and nothing to file.
    Existing,
}

/// Where a claim goes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Route {
    Keep,
    File,
    Discard,
}

/// A permitted decision and reason, as the judge writes the pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    KeepRequirement,
    KeepHarm,
    KeepOrdinary,
    FileOlder,
    DiscardFalse,
    DiscardOlder,
    DiscardMinor,
}

impl Decision {
    pub const ALL: [Self; 7] = [
        Self::KeepRequirement,
        Self::KeepHarm,
        Self::KeepOrdinary,
        Self::FileOlder,
        Self::DiscardFalse,
        Self::DiscardOlder,
        Self::DiscardMinor,
    ];

    /// The two words of the answer's line.
    #[must_use]
    pub const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::KeepRequirement => ("KEEP", "requirement"),
            Self::KeepHarm => ("KEEP", "harm"),
            Self::KeepOrdinary => ("KEEP", "ordinary"),
            Self::FileOlder => ("FILE", "older"),
            Self::DiscardFalse => ("DISCARD", "false"),
            Self::DiscardOlder => ("DISCARD", "older"),
            Self::DiscardMinor => ("DISCARD", "minor"),
        }
    }

    #[must_use]
    pub const fn route(self) -> Route {
        match self {
            Self::KeepRequirement | Self::KeepHarm | Self::KeepOrdinary => Route::Keep,
            Self::FileOlder => Route::File,
            Self::DiscardFalse | Self::DiscardOlder | Self::DiscardMinor => Route::Discard,
        }
    }

    const fn allowed(self, subject: Subject) -> bool {
        match subject {
            Subject::Change => true,
            Subject::Existing => matches!(
                self,
                Self::KeepHarm | Self::KeepOrdinary | Self::DiscardFalse | Self::DiscardMinor
            ),
        }
    }
}

/// The judge's line for one claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict {
    pub id: String,
    pub decision: Decision,
    pub evidence: String,
}

impl Verdict {
    /// The line as the judge gives it.
    #[must_use]
    pub fn line(&self) -> String {
        let (decision, reason) = self.decision.words();
        format!("{} | {decision} | {reason} | {}", self.id, self.evidence)
    }
}

/// One line of an answer.
fn verdict(line: &str, subject: Subject) -> Option<Verdict> {
    let cells: Vec<&str> = line.splitn(4, '|').map(str::trim).collect();
    let [id, decision, reason, evidence] = cells[..] else {
        return None;
    };
    let decision = Decision::ALL
        .into_iter()
        .find(|known| known.words() == (decision, reason) && known.allowed(subject))?;
    (!evidence.is_empty()).then(|| Verdict {
        id: id.to_owned(),
        decision,
        evidence: evidence.to_owned(),
    })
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
    let mut faults = Vec::new();
    let mut given: BTreeMap<String, Verdict> = BTreeMap::new();
    for (at, line) in answer.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let number = at + 1;
        match verdict(line, subject) {
            None => faults.push(format!(
                "line {number} is no `<id> | <decision> | <reason> | <evidence>` with a permitted pair"
            )),
            Some(verdict) if !inventory.claims.iter().any(|claim| claim.id == verdict.id) => {
                faults.push(format!("line {number} decides a claim it was not given"));
            }
            Some(verdict) if given.contains_key(&verdict.id) => {
                faults.push(format!("{} is decided twice", verdict.id));
            }
            Some(verdict) => {
                given.insert(verdict.id.clone(), verdict);
            }
        }
    }
    let mut verdicts = Vec::new();
    for claim in &inventory.claims {
        match given.remove(&claim.id) {
            Some(verdict) => verdicts.push(verdict),
            None => faults.push(format!("{} is not decided", claim.id)),
        }
    }
    if faults.is_empty() {
        Ok(verdicts)
    } else {
        Err(faults.join("; "))
    }
}

#[cfg(test)]
mod tests;
