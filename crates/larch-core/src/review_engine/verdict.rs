//! What one voice says of a round's claims (#10751): a line for each, in the
//! separate verdict, in an exchange of the discussion, or on a contested item.

use super::{
    asking::was_read,
    call::{CallId, Duty},
    claims::Inventory,
    record::{Record, RecordRef},
    subject::{ClaimId, ItemId, distinct, filled},
};
use crate::implement_epic::panel_answer::{Fault, between_markers, no_key_mark, quoted};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The most exchanges of a discussion (contract 9).
pub const EXCHANGES: u32 = 2;
/// The number of the exchange that an owner's first contest opens. Each later one, of other
/// items, has the next.
pub const CONTEST: u32 = EXCHANGES + 1;

/// What is to become of a claim, the gravest last.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Side {
    /// One recorded line, and nothing else.
    Leave,
    /// Older than the change and outside the required work: an issue of its own.
    File,
    Repair,
}

impl Side {
    const ALL: [Self; 3] = [Self::Leave, Self::File, Self::Repair];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Leave => "leave",
            Self::File => "file",
            Self::Repair => "repair",
        }
    }
}

/// How bad the effect is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Grade {
    Slight,
    Moderate,
    /// Lost work, an unreviewed or wrong merge, something private published, or a run
    /// stopped for good.
    Severe,
}

impl Grade {
    const ALL: [Self; 3] = [Self::Slight, Self::Moderate, Self::Severe];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Slight => "slight",
            Self::Moderate => "moderate",
            Self::Severe => "severe",
        }
    }
}

/// One voice's word on one claim, or on the claims that are one defect with it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub claim: ClaimId,
    pub side: Side,
    pub grade: Grade,
    /// The steps to the effect, or the fact that prevents it, with file and line.
    pub why: String,
    /// The fact that changed the voice's side in this exchange.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<String>,
}

/// A voice's word that `claim` is one defect with `of`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Same {
    pub claim: ClaimId,
    pub of: ClaimId,
    pub why: String,
}

/// A voice's word that `claim` is the defect `of` of an earlier round, come back.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Back {
    pub claim: ClaimId,
    pub of: ItemId,
    pub why: String,
}

/// What one call answered.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Verdicts {
    pub call: CallId,
    /// The claims, before anything was decided.
    pub claims: RecordRef,
    /// The records that its brief showed: none in the separate verdict.
    pub shown: Vec<RecordRef>,
    pub items: Vec<Verdict>,
    pub same: Vec<Same>,
    pub back: Vec<Back>,
}

impl Verdicts {
    /// 0 for the separate verdict, then the number of the exchange.
    #[must_use]
    pub const fn exchange(&self) -> u32 {
        exchange(&self.call)
    }
}

impl AsRef<CallId> for Verdicts {
    fn as_ref(&self) -> &CallId {
        &self.call
    }
}

/// The exchange that `call` is of, as [`Verdicts::exchange`] has it.
#[must_use]
pub const fn exchange(call: &CallId) -> u32 {
    if matches!(call.duty, Duty::Discuss) {
        call.part
    } else {
        0
    }
}

impl Record for Verdicts {
    const KIND: &'static str = "review-verdicts";
    const VERSION: u32 = 1;
    type Id = CallId;

    fn id(&self) -> CallId {
        self.call.clone()
    }

    fn check(&self) -> Result<(), String> {
        if !matches!(self.call.duty, Duty::Position | Duty::Discuss) {
            return Err(format!("{} gives no verdict", self.call));
        }
        self.call.check()?;
        let place = &self.call.place;
        if !self.claims.is_of::<Inventory>(place) {
            return Err("the verdicts are on no inventory of their round".to_owned());
        }
        if (self.exchange() == 0) != self.shown.is_empty() {
            return Err("a separate verdict was shown another one, or an exchange none".to_owned());
        }
        distinct("a verdict", self.items.iter().map(|it| &it.claim))?;
        for one in &self.items {
            let what = format!("claim {}", one.claim);
            filled(&what, "steps or fact", &one.why)?;
            if let Some(changed) = &one.changed {
                filled(&what, "fact that changed its side", changed)?;
            }
        }
        let alike = self.same.iter().map(|it| (&it.claim, &it.why));
        let back = self.back.iter().map(|it| (&it.claim, &it.why));
        for (claim, why) in alike.chain(back) {
            filled(&format!("claim {claim}"), "reason to be one defect", why)?;
        }
        Ok(())
    }
}

/// What an answer may name, and how its evidence is looked up.
pub struct Form<'a> {
    /// The claims asked about, each with the side that the voice took last.
    pub asked: &'a [(ClaimId, Option<Side>)],
    /// Every claim of the round. Only a separate verdict names duplicates.
    pub all: &'a BTreeSet<ClaimId>,
    /// The defects of earlier rounds.
    pub earlier: &'a BTreeSet<ItemId>,
    /// Whether a text names a file and line that is there, or quotes the requirements.
    pub shows: &'a dyn Fn(&str) -> Result<bool, String>,
}

/// The lines of an answer.
pub type Lines = (Vec<Verdict>, Vec<Same>, Vec<Back>);

fn word<T: Copy>(all: &[T], name: impl Fn(T) -> &'static str, said: &str) -> Option<T> {
    let said = said.trim().trim_matches(['`', '*']);
    let is = |it: &&T| name(**it).eq_ignore_ascii_case(said);
    all.iter().find(is).copied()
}

/// The verdict that `cells` give on `claim`, whose voice took the side `last` before.
fn verdict(claim: ClaimId, last: Option<Side>, cells: &[&str]) -> Result<Verdict, String> {
    let (side, grade, why) = match cells {
        [side, grade, why] => (
            word(&Side::ALL, Side::word, side),
            word(&Grade::ALL, Grade::word, grade),
            *why,
        ),
        _ => (None, None, ""),
    };
    let (Some(side), Some(grade)) = (side, grade) else {
        return Err(format!(
            "{claim}: after its name come `repair`, `leave` or `file`, then `severe`, `moderate` or `slight`, then the reason, with ` | ` between them"
        ));
    };
    // In an exchange it says first whether its side is what it was.
    let (stays, why) = match last {
        None => (None, why),
        Some(_) => match why.split_once('|') {
            Some((stand, why)) => (Some(stand.trim()), why.trim()),
            None => (Some(""), why),
        },
    };
    let changed = stays
        .and_then(|it| it.strip_prefix("changed:"))
        .map(|it| it.trim().to_owned());
    if stays.is_some_and(|it| it != "stays") && changed.is_none() {
        return Err(format!(
            "{claim}: after the grade comes `stays`, or `changed: <the fact, with its file and line>`, then ` | ` and the reason"
        ));
    }
    if last.is_some_and(|it| it != side) != changed.is_some() {
        return Err(format!(
            "{claim}: it says `stays` with another side than your last one, or `changed:` with the same. A change of side needs `changed: <the fact that caused it, with its file and line>`"
        ));
    }
    Ok(Verdict {
        claim,
        side,
        grade,
        why: why.to_owned(),
        changed,
    })
}

/// Read `answer`: a line for every claim asked about, and those on duplicates.
///
/// # Errors
/// Every fault of it at once, in words that its author may be told.
pub fn read_answer(form: &Form<'_>, answer: &str) -> Result<Lines, Fault> {
    no_key_mark(answer)?;
    let lines = between_markers(answer).map_err(Fault::new)?;
    was_read(&lines)?;
    let (mut items, mut same, mut back) = (Vec::<Verdict>::new(), Vec::new(), Vec::new());
    let mut faults = Vec::new();
    let mut unshown = Vec::new();
    for line in lines.iter().map(|it| it.trim()).filter(|it| !it.is_empty()) {
        let (id, rest) = line.split_once('|').unwrap_or((line, ""));
        let id = ClaimId::new(id.trim())
            .ok()
            .filter(|it| form.all.contains(it));
        let Some(claim) = id else {
            faults.push(format!(
                "{} begins with no claim of this round",
                quoted(line)
            ));
            continue;
        };
        let cells: Vec<&str> = rest.splitn(3, '|').map(str::trim).collect();
        let is = |name: &str| cells[0].eq_ignore_ascii_case(name);
        if let (true, [_, of, why]) = (is("same"), &cells[..]) {
            match ClaimId::new(of).ok().filter(|it| form.all.contains(it)) {
                Some(of) if of != claim => same.push(Same {
                    claim,
                    of,
                    why: (*why).to_owned(),
                }),
                _ => faults.push(format!("{claim}: SAME names no other claim of this round")),
            }
            continue;
        }
        if let (true, [_, of, why]) = (is("known"), &cells[..]) {
            match ItemId::new(of).ok().filter(|it| form.earlier.contains(it)) {
                Some(of) => back.push(Back {
                    claim,
                    of,
                    why: (*why).to_owned(),
                }),
                None => faults.push(format!(
                    "{claim}: KNOWN names no defect of an earlier round"
                )),
            }
            continue;
        }
        let Some((_, last)) = form.asked.iter().find(|(it, _)| *it == claim) else {
            faults.push(format!("{claim} isn't asked about"));
            continue;
        };
        let read = match verdict(claim, *last, &cells) {
            Ok(read) => read,
            Err(why) => {
                faults.push(why);
                continue;
            }
        };
        let Verdict { claim, .. } = &read;
        for text in std::iter::once(&read.why).chain(&read.changed) {
            if !(form.shows)(text).map_err(Fault::of_content)? && !unshown.contains(claim) {
                unshown.push(claim.clone());
            }
        }
        if items.iter().any(|it| it.claim == *claim) {
            faults.push(format!("{claim} has two verdicts"));
            continue;
        }
        items.push(read);
    }
    let missing = form.asked.iter().map(|(claim, _)| claim);
    let missing = missing.filter(|it| items.iter().all(|one| one.claim != **it));
    let missing: Vec<&str> = missing.map(ClaimId::as_str).collect();
    if !missing.is_empty() && faults.is_empty() {
        faults.push(format!("no verdict on {}", missing.join(", ")));
    }
    if !faults.is_empty() {
        return Err(Fault::new(faults.join("; ")));
    }
    if !unshown.is_empty() {
        let unshown: Vec<&str> = unshown.iter().map(ClaimId::as_str).collect();
        return Err(Fault::of_content(format!(
            "{}: the reason, or the fact that changed your side, names no file and line of the repository that exists, and quotes no sentence of the issue or epic that stands there. Give `path:line`, or quote the sentence in double quotes, where `...` may stand for words left out",
            unshown.join(", ")
        )));
    }
    // In the order of the question, whatever order its author chose.
    let place = |one: &Verdict| form.asked.iter().position(|(claim, _)| *claim == one.claim);
    items.sort_by_key(place);
    Ok((items, same, back))
}
