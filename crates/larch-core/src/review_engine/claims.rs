//! The inventory of a round's claims, with their groups and decisions.
//!
//! The command joins findings of the same place and the same failure text to
//! one claim. The two voices name the other duplicates, and settle each group
//! once. An inventory without a claim is a round that found nothing, and
//! needs no voice.

use super::{
    call::{CallId, Duty},
    record::Record,
    settled::{Said, Settlement},
    settling::word,
    subject::{
        Assignment, ClaimId, ClaimRef, Evidence, FindingRef, ItemId, Obligation, Party, Place,
        Revision, check_evidence, distinct, filled,
    },
    verdict::Side,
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
    /// claim was settled, so this one isn't.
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
    /// by this claim.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub carried: BTreeSet<ItemId>,
    /// What nobody could examine, where the claim says only that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen: Option<Obligation>,
    /// It came of something that is kept on this machine, so it stays here too,
    /// whatever its words are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
}

/// How far the claims are settled.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Sorting {
    /// The claims are frozen, and nothing is decided on record.
    Pending,
    Ended {
        /// The voices' calls, the failed ones too. None without a claim.
        calls: Vec<CallId>,
        /// Every claim is in exactly one.
        groups: Vec<Group>,
    },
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

/// Claims of one defect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The claim that it goes by, then the others.
    pub claims: Vec<ClaimId>,
    pub outcome: Outcome,
}

/// What becomes of a group.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub side: Side,
    /// Everything that the voices said of it, in order.
    pub said: Vec<Said>,
    /// Why they take its claims for one defect, or for one of an earlier round, and what
    /// they said of each of several before that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joined: Vec<String>,
    /// A voice takes it for an earlier defect that is kept private, so it is private too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

impl Outcome {
    /// Each voice's last word.
    pub fn last_words(&self) -> impl Iterator<Item = &Said> {
        let exchange = self.said.last().map(|it| it.exchange);
        (self.said.iter()).filter(move |it| Some(it.exchange) == exchange)
    }

    /// Each voice's last word in one line, without a name.
    #[must_use]
    pub fn last(&self) -> String {
        let last: Vec<String> = self.last_words().map(|it| word(&it.verdict)).collect();
        last.join(" / ")
    }
}

/// How a voice begins its reason to leave a claim that it couldn't examine either.
pub const NOT_SEEN: &str = "not seen:";

impl Outcome {
    /// Whether every last word says that nobody could tell.
    #[must_use]
    pub fn is_unseen(&self) -> bool {
        let mut last = self.last_words();
        self.side == Side::Leave
            && !self.said.is_empty()
            && last.all(|it| it.verdict.why.to_lowercase().starts_with(NOT_SEEN))
    }
}

/// Where the groups of a settled inventory go.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Routed<'a> {
    pub repair: Vec<&'a Group>,
    /// To the caller's deduplicated filing route.
    pub file: Vec<&'a Group>,
    /// Nowhere.
    pub left: Vec<&'a Group>,
}

/// `text` with its spaces evened out.
pub(super) fn even(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A place and a failure, with what became of it and the claim.
type Decided = BTreeMap<(String, String), (Side, ClaimRef)>;

/// The place and the failure of every claim of the inventories `before`, with the
/// claim that stands for it: of several, one that is to be repaired.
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
            let side = group.outcome.side;
            let claims = group.claims.iter().filter_map(|id| inventory.claim(id));
            // What nobody saw of one cycle's trees says nothing of another's.
            let claims =
                claims.filter(|it| it.unseen.is_none() || inventory.place.same_unit(place));
            for claim in claims {
                for text in &claim.texts {
                    let key = (even(&claim.at), failure(text));
                    if earlier.get(&key).is_none_or(|(other, _)| side > *other) {
                        let claim = ClaimRef {
                            place: inventory.place.clone(),
                            claim: claim.id.clone(),
                        };
                        earlier.insert(key, (side, claim));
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
    /// the title included, are one claim. The voices name the other duplicates.
    /// Without a claim there is nothing to decide.
    ///
    /// A proposal with the place and the failure of a claim of `before`, the
    /// review's earlier inventories, is that claim, whatever its title: nothing
    /// is settled twice. Of several such claims it is one that was to be repaired.
    ///
    /// The same proposals give the same inventory, in whatever order they come.
    ///
    /// # Errors
    /// What [`Record::check`] refuses, and a `before` that is of another review
    /// or isn't settled yet.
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
        if self.sorting != Sorting::Pending && !self.claims.is_empty() {
            return Err(format!("the claims of {} were settled", self.place));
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
            // What still fails, though its claim was once left, is told whole.
            let is_closed = |side: Side| side == Side::Repair || one.carried.is_empty();
            if let Some((_, claim)) =
                (earlier.get(&(at.clone(), failure.clone()))).filter(|(side, _)| is_closed(*side))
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
        let sorting = if claims.is_empty() {
            Sorting::Ended {
                calls: Vec::new(),
                groups: Vec::new(),
            }
        } else {
            Sorting::Pending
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
    /// Claims that aren't settled.
    pub fn routed(&self) -> Result<Routed<'_>, String> {
        let Sorting::Ended { groups, .. } = &self.sorting else {
            return Err(format!("the claims of {} are not settled yet", self.place));
        };
        let mut routed = Routed::default();
        for group in groups {
            match group.outcome.side {
                Side::Repair => routed.repair.push(group),
                Side::File => routed.file.push(group),
                Side::Leave => routed.left.push(group),
            }
        }
        Ok(routed)
    }

    /// The same with the outcome that `settlement` has of each item, which counts after a
    /// contest. Only for a reader: the record that others name stays as it is.
    #[must_use]
    pub fn as_settled(&self, settlement: Option<&Settlement>) -> Self {
        let mut all = self.clone();
        let Sorting::Ended { groups, .. } = &mut all.sorting else {
            return all;
        };
        for item in settlement.iter().flat_map(|it| &it.items) {
            let is_own =
                |it: &&mut Group| it.claims.first() == item.claims.first().map(|it| &it.claim);
            if let Some(group) = groups.iter_mut().find(is_own) {
                group.outcome.side = item.outcome.side();
                group.outcome.said.clone_from(&item.said);
            }
        }
        all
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
    const VERSION: u32 = 2;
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
        let Sorting::Ended { calls, groups } = &self.sorting else {
            return Ok(());
        };
        let voices = [Duty::Position, Duty::Discuss];
        check_calls(&self.place, calls, &voices, !self.claims.is_empty())?;
        let grouped = || groups.iter().flat_map(|group| &group.claims);
        distinct("a claim of a group", grouped())?;
        let known: BTreeSet<&ClaimId> = self.claims.iter().map(|claim| &claim.id).collect();
        if grouped().collect::<BTreeSet<_>>() != known {
            return Err("the groups don't hold exactly the claims".to_owned());
        }
        groups.iter().try_for_each(|group| {
            let first = group.claims.first().ok_or("a group holds no claim")?;
            if group.outcome.said.is_empty() {
                return Err(format!("claim {first}: no voice judged it"));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
impl Outcome {
    /// What both voices said at once of a claim, for a test.
    pub(crate) fn tested(side: Side) -> Self {
        let said = ["child-generic", "child-peer"].map(|by| Said {
            by: Party::new(by).expect("a party"),
            exchange: 0,
            verdict: super::verdict::Verdict {
                claim: ClaimId::new("B001").expect("a claim"),
                side,
                grade: super::verdict::Grade::Moderate,
                why: "src/a.rs:1 shows it".to_owned(),
                changed: None,
            },
        });
        Self {
            side,
            said: said.into(),
            joined: Vec::new(),
            private: false,
        }
    }
}

#[cfg(test)]
mod carried_tests {
    use super::*;
    use crate::review_engine::{
        subject::{Commit, Digest, Unit},
        verdict::{Grade, Verdict},
    };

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

    fn settled(claims: &Inventory, side: Side) -> Inventory {
        let group = |claim: &Claim| Group {
            claims: vec![claim.id.clone()],
            outcome: Outcome {
                side,
                said: vec![Said {
                    by: Party::new("child-generic").expect("a party"),
                    exchange: 0,
                    verdict: Verdict {
                        claim: claim.id.clone(),
                        side,
                        grade: Grade::Moderate,
                        why: "a.rs:1".to_owned(),
                        changed: None,
                    },
                }],
                joined: Vec::new(),
                private: false,
            },
        };
        let all = Inventory {
            sorting: Sorting::Ended {
                calls: vec![CallId {
                    duty: Duty::Position,
                    ..call(claims.place.round)
                }],
                groups: claims.claims.iter().map(group).collect(),
            },
            ..claims.clone()
        };
        all.check().expect("a record");
        all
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
                let before = [settled(&all, Side::Repair)];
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

    /// In the words of a claim that was left, a carried item is still told.
    #[test]
    fn a_carried_claim_outlives_one_that_was_left() {
        let first = found(1, &[("x/a.rs:1", "a loss", false)], &[]);
        for (side, told) in [(Side::Leave, 1), (Side::Repair, 0)] {
            let before = [settled(&first, side)];
            let carried = found(2, &[("x/a.rs:1", "a loss", true)], &before);
            assert_eq!(carried.claims.len(), told, "{side:?}");
            assert_eq!(carried.known.len(), 1 - told, "{side:?}");
            // Another finder that says the same stays with it.
            let both = [("x/a.rs:1", "a loss", true), ("x/a.rs:1", "a loss", false)];
            let both = found(2, &both, &before);
            assert_eq!(both.claims.len(), told, "{side:?}");
            assert!(both.claims.iter().all(|it| it.from.len() == 2));
            assert_eq!(both.known.len(), 2 * (1 - told), "{side:?}");
            let new = found(2, &[("x/a.rs:1", "a loss", false)], &before);
            assert_eq!(new.known.len(), 1, "{side:?}");
        }
    }

    /// What nobody saw on one cycle's trees is matched in that cycle alone; what
    /// somebody found is matched in the next one too.
    #[test]
    fn an_unseen_claim_is_matched_in_its_own_cycle_alone() {
        let all = [("x/a.rs:1", "a loss", false), ("x/b.rs:1", "unseen", false)];
        let mut first = found(1, &all, &[]);
        first.claims[1].unseen = Some(Obligation::Requirement("r1".to_owned()));
        first = settled(&first, Side::Leave);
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
