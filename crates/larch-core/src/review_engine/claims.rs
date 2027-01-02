//! The inventory of a round's claims, with their groups and decisions.
//!
//! The command joins findings of the same place and the same failure text to
//! one claim. The judge names the other duplicates and gives each group one
//! decision. An inventory without a claim is a round that found nothing, and
//! needs no judge.

use super::{
    call::{CallId, Duty},
    decision::{Decision, Route},
    record::Record,
    subject::{
        Assignment, ClaimId, ClaimRef, Evidence, FindingRef, ItemId, Obligation, Party, Place,
        Revision, check_evidence, distinct, filled,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A round's claims.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub place: Place,
    /// What was read, one for each PR or project.
    pub revisions: Vec<Revision>,
    /// The searches and checks that answered. Without one, no claim is no
    /// clean round.
    pub answered: Vec<CallId>,
    /// Who examined what in an epic's review. None in a child's, where each
    /// reviewer reads the whole change.
    pub coverage: Vec<Coverage>,
    pub claims: Vec<Claim>,
    /// Each finding that repeats a claim of an earlier round or check. That
    /// claim was judged, so this one isn't.
    pub known: Vec<Known>,
    pub sorting: Sorting,
}

/// A finding of a defect that the review knows already. When that claim was
/// kept and its repair was found done, the defect is back and due again.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub from: FindingRef,
    pub claim: ClaimRef,
    /// As in [`Claim::kept`], of what said it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// One obligation of one reviewer, and what came of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub what: Obligation,
    pub reviewer: Party,
    pub assignment: Assignment,
    pub result: Examined,
}

/// Whether an obligation was examined.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Examined {
    /// In an answered call, on this evidence.
    Yes { evidence: Vec<Evidence> },
    /// Where the reviewer looked and what is missing, or why no answer came.
    No { why: String },
}

/// Findings of one place and one failure text.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub id: ClaimId,
    pub title: String,
    /// `file:line`, or the unmet requirement.
    pub at: String,
    /// The finders' different texts, each once.
    pub texts: Vec<String>,
    pub from: Vec<FindingRef>,
    /// The evidence of a finder that marks the defect as older than the
    /// change.
    pub older: Option<String>,
    /// Where every finder says that it lies beside the repairs that were checked: why it
    /// is ultra-serious. It gets a repair only if it is critical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<String>,
    /// The items that an earlier review settled and handed on, and that still fail
    /// by this claim. No judge decides it again: it goes to the discussion.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub carried: BTreeSet<ItemId>,
    /// What nobody could examine, where the claim says only that. No judge can
    /// decide it: it goes to the discussion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen: Option<Obligation>,
    /// It came of something that is kept on this machine, so it stays here too,
    /// whatever its words are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// How far the judge's work on an inventory is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Sorting {
    /// The claims are frozen, and nothing is decided on record.
    Pending,
    Ended {
        /// The judge's calls, the failed ones too.
        calls: Vec<CallId>,
        /// Every claim is in exactly one.
        groups: Vec<Group>,
        /// Pairs of groups, each by its first claim, that may be one defect
        /// and that no judge could tell apart.
        maybe_same: Vec<(ClaimId, ClaimId)>,
        /// Each claim that a judge found to be the same defect as another.
        same: Vec<Same>,
    },
}

impl Sorting {
    /// The same with a group for each of `claims` that no judge decides. Two of them
    /// on one item may be one defect, and so may one of them and a judged one in the
    /// same file: no judge compared them.
    #[must_use]
    pub fn with_carried(mut self, claims: &[Claim]) -> Self {
        if let Self::Ended {
            groups, maybe_same, ..
        } = &mut self
        {
            let carried: Vec<&Claim> = claims.iter().filter(|it| !it.is_new()).collect();
            let named = |id: &ClaimId| claims.iter().find(|it| it.id == *id);
            let judged: Vec<(ClaimId, BTreeSet<&str>)> = (groups.iter())
                .filter(|it| it.outcome.route() != Route::Discard)
                .filter_map(|it| {
                    let own = it.claims.iter().filter_map(named).flat_map(files);
                    Some((it.claims.first()?.clone(), own.collect()))
                })
                .collect();
            for (at, one) in carried.iter().enumerate() {
                let own = files(one);
                let near = judged.iter().filter(|(_, it)| !it.is_disjoint(&own));
                maybe_same.extend(near.map(|(it, _)| (one.id.clone(), it.clone())));
                groups.push(Group {
                    claims: vec![one.id.clone()],
                    outcome: Outcome::Unfiltered,
                });
                let others = carried[at + 1..].iter();
                let others = others.filter(|it| !it.carried.is_disjoint(&one.carried));
                maybe_same.extend(others.map(|it| (one.id.clone(), it.id.clone())));
            }
            groups.sort_by(|one, other| one.claims.first().cmp(&other.claims.first()));
        }
        self
    }
}

/// One claim that lies in the group of another.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Same {
    pub claim: ClaimId,
    /// Another claim of its group.
    pub of: ClaimId,
    pub why: String,
    /// What its own part had made of it before the last call joined the parts.
    /// The group's outcome is what counts.
    pub was: Option<Outcome>,
}

/// One finding as the inventory takes it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal<'a> {
    pub from: FindingRef,
    pub title: &'a str,
    pub at: &'a str,
    pub text: &'a str,
    pub older: Option<&'a str>,
    /// As in [`Claim::beside`].
    pub beside: Option<&'a str>,
    /// As in [`Claim::carried`].
    pub carried: BTreeSet<ItemId>,
    /// As in [`Claim::unseen`].
    pub unseen: Option<Obligation>,
    /// As in [`Claim::kept`].
    pub kept: bool,
}

/// The lines of a finding's text that come behind its failure.
pub(super) const BEHIND: [&str; 3] = ["Rules:", "Assumption:", "Repair:"];

/// The path or requirement, then the line: claims in this order show neither who
/// raised them nor how serious a finder thought them.
fn order<'a>(at: &'a str, title: &'a str, text: &str) -> (&'a str, u64, &'a str, String) {
    let at = at.trim();
    let (place, line) = (at.split_once(':'))
        .and_then(|(place, rest)| {
            let end = rest.find(|it: char| !it.is_ascii_digit());
            Some((place, rest[..end.unwrap_or(rest.len())].parse().ok()?))
        })
        .unwrap_or((at, 0));
    (place, line, title.trim(), failure(text))
}

impl Proposal<'_> {
    fn order(&self) -> (&str, u64, &str, String) {
        order(self.at, self.title, self.text)
    }
}

impl Claim {
    /// Another finder raised it too. One of them is enough to call it `older`, and all
    /// have to say that it lies `beside` the repairs.
    fn also(&mut self, older: Option<String>, beside: Option<String>) {
        self.older = match (self.older.take(), older) {
            (Some(before), Some(older)) if before != older => Some(format!("{before}\n{older}")),
            (before, older) => before.or(older),
        };
        self.beside = match (self.beside.take(), beside) {
            (Some(before), Some(beside)) if before != beside => Some(format!("{before}\n{beside}")),
            (before, beside) => before.and(beside),
        };
    }

    /// Whether a judge decides it.
    #[must_use]
    pub fn is_new(&self) -> bool {
        self.carried.is_empty() && self.unseen.is_none()
    }

    fn order(&self) -> (&str, u64, &str, String) {
        let text = self.texts.first().map_or("", String::as_str);
        order(&self.at, &self.title, text)
    }
}

/// What goes wrong by `text`, without what its finder cites, assumes and would
/// do: up to the first such line, its spaces evened out.
pub(super) fn failure(text: &str) -> String {
    let own = |line: &&str| !BEHIND.iter().any(|label| line.starts_with(label));
    let words = text.lines().take_while(own).flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

/// The files that `claim` lies in, whole and without their lines, or its
/// requirement.
fn files(claim: &Claim) -> BTreeSet<&str> {
    claim.at.split(", ").map(file_of).collect()
}

/// The file of the one place `at`, as a claim names it.
pub(crate) fn file_of(at: &str) -> &str {
    let at = at.trim().trim_matches('`');
    let is_line = |it: &str| it.starts_with(|it: char| it.is_ascii_digit());
    let parts = at.rsplit_once(':').filter(|(_, line)| is_line(line));
    parts.map_or(at, |(file, _)| file)
}

/// Each file that the places `at` of a claim can mean: a name can have the separator of
/// places itself.
pub(crate) fn files_maybe(at: &str) -> BTreeSet<String> {
    let parts: Vec<&str> = at.split(", ").collect();
    let runs = (0..parts.len()).flat_map(|from| (from..parts.len()).map(move |to| (from, to)));
    runs.map(|(from, to)| file_of(&parts[from..=to].join(", ")).to_owned())
        .collect()
}

/// Claims of one defect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The claim that holds the decision, then the others.
    pub claims: Vec<ClaimId>,
    pub outcome: Outcome,
}

/// What the judge made of a group.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Outcome {
    Decided {
        #[serde(with = "words")]
        decision: Decision,
        /// The deciding fact, as the judge's line gives it.
        fact: String,
    },
    /// Every attempt of its part failed, or its `false` named no evidence that is there:
    /// it goes to the discussion undecided.
    Unfiltered,
}

impl Outcome {
    /// Which outcome stands for one defect that has several, the lowest first:
    /// kept, then undecided, then any other.
    #[must_use]
    pub const fn rank(&self) -> u8 {
        match (self, self.route()) {
            (Self::Unfiltered, _) => 1,
            (_, Route::Keep) => 0,
            _ => CLOSED,
        }
    }

    /// Where its claims go. What no judge could decide goes to the discussion.
    #[must_use]
    pub const fn route(&self) -> Route {
        match self {
            Self::Decided { decision, .. } => decision.route(),
            Self::Unfiltered => Route::Keep,
        }
    }
}

/// The rank of what goes to no discussion.
const CLOSED: u8 = 2;

/// Where the groups of a sorted inventory go.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Routed<'a> {
    /// To settlement: the kept ones, and those no judge could decide.
    pub kept: Vec<&'a Group>,
    /// To the caller's deduplicated filing route.
    pub file: Vec<&'a Group>,
    /// To be filed once settlement has said which of those beside a kept one are
    /// one defect with it.
    /// [`Settlement::released`](super::settled::Settlement::released) names the
    /// others.
    pub held: Vec<&'a Group>,
    /// Nowhere. Only the count and the judge's lines are told.
    pub discarded: Vec<&'a Group>,
}

/// A decision as the judge writes it: `KEEP harm`.
mod words {
    use super::Decision;
    use serde::{Deserialize as _, Deserializer, Serializer, de::Error as _};

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde calls it with a reference"
    )]
    pub fn serialize<S: Serializer>(decision: &Decision, to: S) -> Result<S::Ok, S::Error> {
        let (decision, reason) = decision.words();
        to.collect_str(&format_args!("{decision} {reason}"))
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(from: D) -> Result<Decision, D::Error> {
        let text = String::deserialize(from)?;
        Decision::ALL
            .into_iter()
            .find(|known| text.split_once(' ') == Some(known.words()))
            .ok_or_else(|| D::Error::custom(format!("`{text}` is no decision of a judge")))
    }
}

/// `text` with its spaces evened out.
pub(super) fn even(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A place and a failure, with the rank of what became of it and the claim.
type Decided = BTreeMap<(String, String), (u8, ClaimRef)>;

/// The place and the failure of every claim of the inventories `before`, with the
/// claim that stands for it: of several, the one that was kept.
fn decided(place: &Place, before: &[Inventory]) -> Result<Decided, String> {
    let mut earlier = Decided::new();
    for inventory in before.iter().filter(|it| it.place != *place) {
        if !inventory.place.of_one_review(place) {
            return Err(format!(
                "{} is no part of {place}'s review",
                inventory.place
            ));
        }
        inventory.routed()?;
        let Sorting::Ended { groups, .. } = &inventory.sorting else {
            continue;
        };
        for group in groups {
            let rank = group.outcome.rank();
            let claims = group.claims.iter().filter_map(|id| inventory.claim(id));
            // What nobody saw of one cycle's trees says nothing of another's.
            let claims =
                claims.filter(|it| it.unseen.is_none() || inventory.place.same_unit(place));
            for claim in claims {
                for text in &claim.texts {
                    let key = (even(&claim.at), failure(text));
                    if earlier.get(&key).is_none_or(|(other, _)| rank < *other) {
                        let claim = ClaimRef {
                            place: inventory.place.clone(),
                            claim: claim.id.clone(),
                        };
                        earlier.insert(key, (rank, claim));
                    }
                }
            }
        }
    }
    Ok(earlier)
}

/// Refuse calls of another round or duty, one named twice, and none when some
/// are `needed`.
fn check_calls(
    place: &Place,
    calls: &[CallId],
    duties: &[Duty],
    needed: bool,
) -> Result<(), String> {
    if needed && calls.is_empty() {
        return Err(format!("no call is named for {duties:?}"));
    }
    distinct("a call", calls)?;
    calls.iter().try_for_each(|call| {
        call.check()?;
        if call.place == *place && duties.contains(&call.duty) {
            Ok(())
        } else {
            Err(format!(
                "a call of {} is none of {duties:?} here",
                call.reviewer
            ))
        }
    })
}

impl Inventory {
    /// The undecided claims of `proposals`, all that the calls `answered` raised
    /// in the round `place`. Those of the same place and the same failure text,
    /// the title included, are one claim. The judge names the other duplicates.
    /// Without a claim there is nothing to decide.
    ///
    /// A proposal with the place and the failure of a claim of `before`, the
    /// review's earlier inventories, is that claim, whatever its title: nothing
    /// is judged twice. Of several such claims it is the one that was kept.
    ///
    /// The same proposals give the same inventory, in whatever order they come.
    ///
    /// # Errors
    /// What [`Record::check`] refuses, and a `before` that is of another review
    /// or isn't sorted yet.
    pub fn collect(
        (place, revisions): (&Place, &[Revision]),
        answered: Vec<CallId>,
        coverage: Vec<Coverage>,
        proposals: Vec<Proposal<'_>>,
        before: &[Self],
    ) -> Result<Self, String> {
        let none = Self {
            place: place.clone(),
            revisions: revisions.to_vec(),
            answered,
            coverage,
            claims: Vec::new(),
            known: Vec::new(),
            sorting: Sorting::Pending,
        };
        none.with(proposals, before)
    }

    /// The undecided inventory with `proposals` too, as if [`Self::collect`] had
    /// got them with the others.
    ///
    /// # Errors
    /// As [`Self::collect`], and an inventory whose claims are decided.
    pub fn with(self, mut proposals: Vec<Proposal<'_>>, before: &[Self]) -> Result<Self, String> {
        if self.sorting != Sorting::Pending && self.claims.iter().any(Claim::is_new) {
            return Err(format!("the claims of {} were sorted", self.place));
        }
        let place = &self.place;
        proposals.sort_by(|one, other| (one.order(), &one.from).cmp(&(other.order(), &other.from)));
        let earlier = decided(place, before)?;
        // Whoever says the same of the same place says it of the same item. So each
        // finder stays with the claim.
        let mut failing: BTreeMap<(String, String), BTreeSet<ItemId>> = BTreeMap::new();
        for one in proposals.iter().filter(|it| !it.carried.is_empty()) {
            let own = failing.entry((even(one.at), failure(one.text)));
            own.or_default().extend(one.carried.iter().cloned());
        }
        let kept: BTreeSet<(String, String)> = (proposals.iter().filter(|it| it.kept))
            .map(|one| (even(one.at), failure(one.text)))
            .collect();
        for one in &mut proposals {
            let said = (even(one.at), failure(one.text));
            if let Some(items) = failing.get(&said) {
                one.carried.clone_from(items);
            }
            one.kept |= kept.contains(&said);
        }
        let (mut claims, mut known) = (self.claims, self.known);
        let mut seen: BTreeMap<(String, String, String), usize> = (claims.iter().enumerate())
            .flat_map(|(at, claim)| claim.texts.iter().map(move |text| (at, claim, text)))
            .map(|(at, claim, text)| {
                let key = (even(&claim.at), even(&claim.title), failure(text));
                (key, at)
            })
            .collect();
        for one in proposals {
            let (at, failure) = (even(one.at), failure(one.text));
            // What still fails, though its claim was once discarded, is told whole.
            let is_closed = |rank: u8| rank < CLOSED || one.carried.is_empty();
            if let Some((_, claim)) =
                (earlier.get(&(at.clone(), failure.clone()))).filter(|(rank, _)| is_closed(*rank))
            {
                known.push(Known {
                    from: one.from,
                    claim: claim.clone(),
                    kept: one.kept,
                });
                continue;
            }
            let key = (at, even(one.title), failure);
            let text = one.text.trim().to_owned();
            let older = one.older.map(|it| it.trim().to_owned());
            let beside = one.beside.map(str::to_owned);
            if let Some(at) = seen.get(&key).copied() {
                let claim = &mut claims[at];
                claim.from.push(one.from);
                claim.carried.extend(one.carried);
                claim.kept |= one.kept;
                if !claim.texts.contains(&text) {
                    claim.texts.push(text);
                }
                claim.also(older, beside);
                continue;
            }
            seen.insert(key, claims.len());
            claims.push(Claim {
                id: ClaimId::new(&format!("B{:03}", claims.len() + 1))?,
                title: one.title.trim().to_owned(),
                at: one.at.trim().to_owned(),
                texts: vec![text],
                from: vec![one.from],
                older,
                beside,
                carried: one.carried,
                unseen: one.unseen,
                kept: one.kept,
            });
        }
        claims.sort_by(|one, other| one.order().cmp(&other.order()));
        for (number, claim) in (1..).zip(&mut claims) {
            claim.id = ClaimId::new(&format!("B{number:03}"))?;
        }
        let sorting = if claims.iter().any(Claim::is_new) {
            Sorting::Pending
        } else {
            let nobody = Sorting::Ended {
                calls: Vec::new(),
                groups: Vec::new(),
                maybe_same: Vec::new(),
                same: Vec::new(),
            };
            nobody.with_carried(&claims)
        };
        let inventory = Self {
            sorting,
            claims,
            known,
            place: self.place,
            revisions: self.revisions,
            answered: self.answered,
            coverage: self.coverage,
        };
        Record::check(&inventory)?;
        Ok(inventory)
    }

    /// Where each group goes.
    ///
    /// # Errors
    /// Claims that no judge's work has ended on.
    pub fn routed(&self) -> Result<Routed<'_>, String> {
        let Sorting::Ended {
            groups, maybe_same, ..
        } = &self.sorting
        else {
            return Err(format!("the claims of {} are not sorted yet", self.place));
        };
        // A claim to be filed is held back beside a kept one, and so is every
        // other to be filed that may be one defect with a held one.
        let route = |id: &ClaimId| {
            let own = groups.iter().find(|it| it.claims.first() == Some(id));
            own.map(|it| it.outcome.route())
        };
        let mut waits: BTreeSet<&ClaimId> = BTreeSet::new();
        loop {
            let before = waits.len();
            for (one, other) in maybe_same {
                for (own, beside) in [(one, other), (other, one)] {
                    if route(own) == Some(Route::File)
                        && (route(beside) == Some(Route::Keep) || waits.contains(beside))
                    {
                        waits.insert(own);
                    }
                }
            }
            if waits.len() == before {
                break;
            }
        }
        let mut routed = Routed::default();
        for group in groups {
            let held = group.claims.first().is_some_and(|id| waits.contains(id));
            match group.outcome.route() {
                Route::Keep => routed.kept.push(group),
                Route::File if held => routed.held.push(group),
                Route::File => routed.file.push(group),
                Route::Discard => routed.discarded.push(group),
            }
        }
        Ok(routed)
    }

    /// Whether positions are to be asked for: something is kept, or went on
    /// undecided.
    ///
    /// # Errors
    /// As [`Self::routed`]: claims not sorted yet are never nothing to discuss.
    pub fn needs_discussion(&self) -> Result<bool, String> {
        Ok(!self.routed()?.kept.is_empty())
    }

    /// The claim `id`.
    #[must_use]
    pub fn claim(&self, id: &ClaimId) -> Option<&Claim> {
        self.claims.iter().find(|claim| claim.id == *id)
    }

    fn check_coverage(&self) -> Result<(), String> {
        distinct(
            "an obligation of one reviewer",
            self.coverage
                .iter()
                .map(|it| (&it.what, &it.reviewer, &it.assignment)),
        )?;
        self.coverage.iter().try_for_each(|one| {
            one.what.check()?;
            let what = format!("{}'s coverage", one.reviewer);
            match &one.result {
                Examined::No { why } => filled(&what, "reason", why),
                Examined::Yes { evidence } => {
                    check_evidence(&what, evidence, true)?;
                    let own = |call: &CallId| {
                        call.reviewer == one.reviewer && call.assignment == one.assignment
                    };
                    if self.answered.iter().any(own) {
                        Ok(())
                    } else {
                        Err(format!("{what} has no answered call"))
                    }
                }
            }
        })
    }
}

impl Record for Inventory {
    const KIND: &'static str = "review-claims";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        if self.revisions.is_empty() {
            return Err("the claims are bound to no revision".to_owned());
        }
        distinct("a revision", self.revisions.iter().map(|it| &it.of))?;
        check_calls(
            &self.place,
            &self.answered,
            &[Duty::Search, Duty::Check],
            true,
        )?;
        self.check_coverage()?;
        distinct("a claim", self.claims.iter().map(|claim| &claim.id))?;
        for claim in &self.claims {
            let what = format!("claim {}", claim.id);
            filled(&what, "title", &claim.title)?;
            filled(&what, "place", &claim.at)?;
            if claim.texts.is_empty() || claim.from.is_empty() {
                return Err(format!("{what} has no text or no finder"));
            }
            if claim.from.iter().any(|from| from.place != self.place) {
                return Err(format!("{what} was raised in another round"));
            }
        }
        for one in &self.known {
            if one.from.place != self.place || one.claim.place == self.place {
                return Err("a known claim is one of this round, or raised in another".to_owned());
            }
        }
        let raised = self.claims.iter().flat_map(|claim| &claim.from);
        let known = self.known.iter().map(|one| &one.from);
        distinct("a finding", raised.chain(known))?;
        let Sorting::Ended {
            calls,
            groups,
            maybe_same,
            same,
        } = &self.sorting
        else {
            return Ok(());
        };
        let sorts = [Duty::Sort, Duty::Join];
        let judged = self.claims.iter().any(Claim::is_new);
        check_calls(&self.place, calls, &sorts, judged)?;
        let grouped = || groups.iter().flat_map(|group| &group.claims);
        distinct("a claim of a group", grouped())?;
        let known: BTreeSet<&ClaimId> = self.claims.iter().map(|claim| &claim.id).collect();
        if grouped().collect::<BTreeSet<_>>() != known {
            return Err("the groups don't hold exactly the claims".to_owned());
        }
        for group in groups {
            let Some(first) = group.claims.first() else {
                return Err("a group holds no claim".to_owned());
            };
            if let Outcome::Decided { fact, .. } = &group.outcome {
                filled(&format!("claim {first}"), "deciding fact", fact)?;
            }
        }
        let heads: BTreeSet<&ClaimId> = groups.iter().filter_map(|it| it.claims.first()).collect();
        for (one, other) in maybe_same {
            if one == other || !heads.contains(one) || !heads.contains(other) {
                return Err(format!("{one} and {other} are no two groups"));
            }
        }
        distinct("a duplicate", same.iter().map(|it| &it.claim))?;
        for one in same {
            let (claim, of) = (&one.claim, &one.of);
            filled(
                &format!("claim {claim}"),
                "reason to be one defect",
                &one.why,
            )?;
            let together =
                |group: &Group| group.claims.contains(claim) && group.claims.contains(of);
            if claim == of || !groups.iter().any(together) {
                return Err(format!("{claim} and {of} are not in one group"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod carried_tests {
    use super::*;
    use crate::review_engine::subject::{Commit, Digest, Unit};

    fn place(round: u8) -> Place {
        Place {
            subject: "a/app#1".to_owned(),
            unit: Unit::Epic { cycle: 1 },
            round,
        }
    }

    fn call(round: u8) -> CallId {
        CallId {
            place: place(round),
            reviewer: Party::new("epic-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        }
    }

    /// The claims of `proposals`, each its place, its title and whether it is on an
    /// item that was handed on.
    fn found(round: u8, proposals: &[(&str, &str, bool)], before: &[Inventory]) -> Inventory {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        let revision = Revision {
            of: "a~app@main".to_owned(),
            base: commit("a"),
            head: commit("b"),
        };
        let item = ItemId::new("s1.F1").expect("id");
        let proposals = (1..)
            .zip(proposals)
            .map(|(number, (at, title, carried))| Proposal {
                from: FindingRef {
                    place: place(round),
                    finder: call(round).reviewer,
                    assignment: call(round).assignment,
                    number,
                    record: Digest::of("the answer"),
                },
                title,
                at,
                text: "Actual: the tail is lost",
                older: None,
                beside: None,
                carried: carried.then(|| item.clone()).into_iter().collect(),
                unseen: None,
                kept: false,
            });
        Inventory::collect(
            (&place(round), &[revision]),
            vec![call(round)],
            Vec::new(),
            proposals.collect(),
            before,
        )
        .expect("claims")
    }

    fn judged(claims: &Inventory, id: &str, decision: Decision) -> Inventory {
        let sorting = Sorting::Ended {
            calls: vec![CallId {
                duty: Duty::Sort,
                ..call(claims.place.round)
            }],
            groups: vec![Group {
                claims: vec![ClaimId::new(id).expect("claim")],
                outcome: Outcome::Decided {
                    decision,
                    fact: "a.rs:1".to_owned(),
                },
            }],
            maybe_same: Vec::new(),
            same: Vec::new(),
        };
        let all = Inventory {
            sorting: sorting.with_carried(&claims.claims),
            ..claims.clone()
        };
        all.check().expect("a record");
        all
    }

    /// The judge compares no carried claim, so one to be filed that lies in the same
    /// file waits until the discussion has said whether they are one defect.
    #[test]
    fn a_claim_beside_a_carried_one_is_not_filed_yet() {
        let near = [
            ("x/a.rs:1", "it still fails", true),
            ("x/a.rs:9", "a loss", false),
        ];
        let far = [near[0], ("x/b.rs:9", "a loss", false)];
        // A shared end of two names is no common file, and a space ends none.
        let alike = [
            ("x/old model.rs:1", "it still fails", true),
            ("y/new model.rs:9", "a loss", false),
        ];
        let odd = [
            ("x/$id/a b.rs:40", "it still fails", true),
            ("x/$id/a b.rs:50-60", "a loss", false),
        ];
        for (proposals, held) in [(near, 1), (far, 0), (alike, 0), (odd, 1)] {
            let all = judged(&found(1, &proposals, &[]), "B002", Decision::FileOlder);
            let routed = all.routed().expect("routed");
            assert_eq!((routed.kept.len(), routed.held.len()), (1, held));
            assert_eq!(routed.file.len(), 1 - held);
        }
    }

    /// A claim is kept here once one of those that say the same is, be they one claim or
    /// two with titles of their own.
    #[test]
    fn a_claim_is_kept_with_what_says_the_same() {
        let of = |round, number, title, kept| Proposal {
            beside: None,
            unseen: None,
            from: FindingRef {
                place: place(round),
                finder: call(round).reviewer,
                assignment: call(round).assignment,
                number,
                record: Digest::of("the answer"),
            },
            title,
            at: "x/a.rs:1",
            text: "Actual: the tail is lost",
            older: None,
            carried: BTreeSet::new(),
            kept,
        };
        for other in ["a loss", "the tail"] {
            for (first, second) in [(false, false), (true, false), (false, true)] {
                let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
                let revision = Revision {
                    of: "a~app@main".to_owned(),
                    base: commit("a"),
                    head: commit("b"),
                };
                let proposals = vec![of(1, 1, "a loss", first), of(1, 2, other, second)];
                let all = Inventory::collect(
                    (&place(1), &[revision]),
                    vec![call(1)],
                    Vec::new(),
                    proposals,
                    &[],
                );
                let all = all.expect("claims");
                assert_ne!(all.claims.len(), 0);
                assert!(all.claims.iter().all(|it| it.kept == (first || second)));
                let all = all
                    .with(vec![of(1, 3, "a loss", true)], &[])
                    .expect("claims");
                assert!(all.claims[0].kept);
                // So is what only repeats a claim of an earlier round.
                if all.claims.len() > 1 {
                    continue;
                }
                let before = [judged(&all, "B001", Decision::KeepHarm)];
                let again = Inventory::collect(
                    (&place(2), &all.revisions),
                    vec![call(2)],
                    Vec::new(),
                    vec![of(2, 1, "a loss", second)],
                    &before,
                );
                assert_eq!(again.expect("claims").known[0].kept, second);
            }
        }
    }

    /// In the words of a claim that was discarded, a carried item is still told.
    #[test]
    fn a_carried_claim_outlives_a_discarded_one() {
        let first = found(1, &[("x/a.rs:1", "a loss", false)], &[]);
        for (decision, told) in [(Decision::DiscardMinor, 1), (Decision::KeepHarm, 0)] {
            let before = [judged(&first, "B001", decision)];
            let carried = found(2, &[("x/a.rs:1", "a loss", true)], &before);
            assert_eq!(carried.claims.len(), told, "{decision:?}");
            assert_eq!(carried.known.len(), 1 - told, "{decision:?}");
            // Another finder that says the same stays with it.
            let both = [("x/a.rs:1", "a loss", true), ("x/a.rs:1", "a loss", false)];
            let both = found(2, &both, &before);
            assert_eq!(both.claims.len(), told, "{decision:?}");
            assert!(both.claims.iter().all(|it| it.from.len() == 2));
            assert_eq!(both.known.len(), 2 * (1 - told), "{decision:?}");
            let new = found(2, &[("x/a.rs:1", "a loss", false)], &before);
            assert_eq!(new.known.len(), 1, "{decision:?}");
        }
    }

    /// What nobody saw on one cycle's trees is matched in that cycle alone; what
    /// somebody found is matched in the next one too.
    #[test]
    fn an_unseen_claim_is_matched_in_its_own_cycle_alone() {
        let all = [("x/a.rs:1", "a loss", false), ("x/b.rs:1", "unseen", false)];
        let mut first = found(1, &all, &[]);
        first.claims[1].unseen = Some(Obligation::Requirement("r1".to_owned()));
        let groups = vec![Group {
            claims: vec![first.claims[0].id.clone()],
            outcome: Outcome::Unfiltered,
        }];
        let sorting = Sorting::Ended {
            calls: Vec::new(),
            groups,
            maybe_same: Vec::new(),
            same: Vec::new(),
        };
        first.sorting = sorting.with_carried(&first.claims);
        for (cycle, round, matched) in [(1, 2, 2), (2, 1, 1)] {
            let later = Place {
                unit: Unit::Epic { cycle },
                ..place(round)
            };
            let earlier = decided(&later, &[first.clone()]).expect("the earlier ones");
            assert_eq!(earlier.len(), matched, "cycle {cycle}");
        }
    }
}
