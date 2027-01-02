//! The resolution of an epic (contract 21 of #10465, #9568): what becomes of each
//! serious harm that is left after the last cycle of its final review.
//!
//! One ledger of events holds all of it: the first inventory, every choice with
//! the judgments that led to it, how each operation ended, and every disposition.
//! Where a harm stands follows from the events alone, each time anew. An event
//! that doesn't follow is refused, so a stop, another session or another name
//! for the same harm never brings a spent choice back. Every series ends: each
//! of its four remedies runs once at most, each with one recovery at most.

pub mod carrying;

use super::{
    epic_snapshot::map::Interface, fell_short::FellShort, grand_review::operation, phases::LIMIT,
    table::reference_step,
};
use crate::review_engine::{
    record::Record,
    remedies::{Choice, Landed, Open, Weighed, chosen, plans},
    subject::{ItemId, Place, Revision, Severity, Unit, distinct, filled},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Related harms that one series of choices is for.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Harm {
    pub open: Vec<Open>,
    /// The paths where they lie and the interfaces of these. None when nobody can
    /// tell, and then they may meet every other.
    pub touches: BTreeSet<String>,
}

/// Something that happened, in the order in which it did.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Event {
    /// The first inventory, once, also when it is empty.
    Froze { harms: Vec<Harm> },
    /// A serious defect that was found after that, and is no regression of the
    /// operation whose check found it.
    Found {
        harm: Harm,
        /// The PR that brought it, `None` when that is uncertain.
        change: Option<String>,
        /// The operation whose own change it is a defect of: a note in the docs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u16>,
    },
    /// The three have judged what is left for `series`. The operation that follows
    /// from it begins: a remedy, a recovery, or the harm's documentation. None does
    /// when no recovery is worth it.
    Judged {
        series: String,
        weighed: Vec<Weighed>,
        /// What the operation's plans touch.
        touches: BTreeSet<String>,
        /// The target branches as the three read them.
        read: Vec<Revision>,
    },
    /// Operation `number` changed nothing, and can't any more.
    Unlanded { number: u16, why: String },
    /// The merged result of operation `number` was checked, once.
    Checked {
        number: u16,
        prs: Vec<String>,
        conditions: Vec<Held>,
        /// The exit criteria of the epic that don't hold on it, by their ids.
        unmet: Vec<String>,
        /// The serious defects that it brought.
        regressions: Vec<Open>,
    },
    /// The harm is left, and people are told as far as `writes` says. Once more
    /// while one of them is outstanding: those that are there stay.
    Documented { number: u16, writes: Vec<Write> },
    /// The child that had to write the notes of operation `number` ended without them.
    /// The operation goes on under the next number, so that another child writes them.
    Again { number: u16 },
}

/// Whether a defect's condition holds in one project.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Held {
    pub defect: ItemId,
    pub project: String,
    pub done: bool,
    pub why: String,
    /// Why it still fails can tell of something that is kept on this machine, so the
    /// defect is private from then on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// As in [`FellShort::untold`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untold: bool,
}

/// What people are told by.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Means {
    /// An ordinary issue outside the epic.
    Issue,
    /// The note where users would look.
    Docs,
    /// The file on this machine, in place of both, for what is about security.
    Private,
}

impl Means {
    const fn word(self) -> &'static str {
        match self {
            Self::Issue => "its issue",
            Self::Docs => "its note in the docs",
            Self::Private => "its private file",
        }
    }
}

/// One write that tells people of a harm.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    pub project: String,
    pub means: Means,
    /// The issue, PR or file that is there, or why it is outstanding.
    pub there: Result<String, String>,
}

/// The ledger.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub place: Place,
    pub events: Vec<Event>,
}

/// How an operation ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Unlanded(String),
    /// Its conditions hold and it broke nothing.
    Done,
    /// At least one condition doesn't hold.
    Failed(String),
    /// It did serious harm.
    Harmful(Vec<Open>),
    Documented(Vec<Write>),
}

/// One operation of a series.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Operation {
    pub number: u16,
    pub choice: Choice,
    /// What it has to take away, or the harms that it tells of.
    pub targets: Vec<Open>,
    pub weighed: Vec<Weighed>,
    pub touches: BTreeSet<String>,
    /// The target branches before it, as the three read them.
    pub read: Vec<Revision>,
    pub prs: Vec<String>,
    pub outcome: Option<Outcome>,
    /// The targets that its check found still open.
    pub open: Vec<Open>,
    /// How many of the targets there were when it was chosen. Its check can have begun
    /// before the others came.
    chosen: usize,
    /// How many children ended without the notes that they had to write.
    replaced: u8,
    /// The projects that had their note before the last of them.
    noted: Vec<String>,
}

impl Operation {
    const fn is_open(&self) -> bool {
        self.outcome.is_none()
    }

    /// Whether notes in the docs are all that is outstanding of what it had to write.
    fn lacks_notes(&self) -> bool {
        let Some(Outcome::Documented(all)) = &self.outcome else {
            return false;
        };
        let mut open = all.iter().filter(|it| it.there.is_err()).peekable();
        open.peek().is_some() && open.all(|it| it.means == Means::Docs)
    }

    /// Whether another child may write the notes that its own didn't.
    #[must_use]
    pub fn may_go_on(&self) -> bool {
        self.lacks_notes() && self.replaced < REPLACED
    }

    /// Whether `pr` is one that it landed, its note in the docs included.
    fn has(&self, pr: &str) -> bool {
        let is_note = |it: &Write| it.means == Means::Docs && it.there.as_deref() == Ok(pr);
        self.prs.iter().any(|it| it == pr)
            || matches!(&self.outcome, Some(Outcome::Documented(all)) if all.iter().any(is_note))
    }
}

/// What a series needs next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    /// The three judge the remedies that are left.
    Choose,
    /// The three judge how the last remedy's harm is taken away.
    Recover,
    /// The last operation is under way.
    Carry,
    Over,
}

/// The choices of one harm, and where it stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Series {
    /// `h1` of the first inventory, `l1` of a later discovery.
    pub name: String,
    pub harm: Harm,
    /// For a later discovery the PR that brought it.
    pub change: Option<String>,
    /// Every remedy that was tried or passed over, with why.
    pub spent: BTreeMap<Choice, String>,
    pub operations: Vec<Operation>,
    /// What of the harm is still open by the last check.
    pub left: Vec<Open>,
    /// What its operations did that nothing took back, and what else was found of its
    /// change too late. No remedy is for it.
    pub did: Vec<Open>,
    /// The exit criteria that didn't hold at its last check.
    pub unmet: Vec<String>,
    /// The operation of another series that reverts its change for it too, until
    /// that one is settled.
    shares: Option<u16>,
    stage: Stage,
}

/// Something that may begin or go on now.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Due<'a> {
    /// Ask the three. `leaving` is false for a recovery.
    Ask {
        series: &'a Series,
        open: Vec<Open>,
        /// What is left as well, and that no remedy is for.
        also: Vec<Open>,
        options: Vec<Choice>,
        leaving: bool,
    },
    /// Carry the operation on until it is checked, or its harm told.
    Carry {
        series: &'a Series,
        operation: &'a Operation,
    },
}

/// So many further children may write the notes of one harm.
const REPLACED: u8 = 2;

/// The number of the operation after `all`.
fn next(all: &[Series]) -> u16 {
    let numbers = all.iter().flat_map(|it| &it.operations).map(|it| it.number);
    numbers.max().unwrap_or(0) + 1
}

/// Whether two harms or operations can affect each other.
fn meet(one: &BTreeSet<String>, other: &BTreeSet<String>) -> bool {
    one.is_empty() || other.is_empty() || !one.is_disjoint(other)
}

/// `paths` with each of the `interfaces` that they produce or consume, and each PR
/// of `landed` that changed one of them or was built on such a PR.
///
/// `landed` names the paths that each changed, `None` when nobody can tell: that one may connect
/// any two places, so nobody can tell what these touch.
#[must_use]
pub fn touches<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    interfaces: &[Interface],
    landed: &[(Landed, Option<Vec<String>>)],
) -> BTreeSet<String> {
    let mut all: BTreeSet<String> = paths.into_iter().map(str::to_owned).collect();
    if landed.iter().any(|(_, its)| its.is_none()) {
        return BTreeSet::new();
    }
    let is_near = |its: &Option<Vec<String>>| its.iter().flatten().any(|it| all.contains(it));
    let changed = landed.iter().filter(|(_, its)| is_near(its));
    let changed = changed.flat_map(|(it, _)| std::iter::once(&it.pr).chain(&it.below));
    let changed: Vec<String> = changed.map(|it| format!("change {it}")).collect();
    let touched = interfaces.iter().filter(|it| {
        let mut own = it.paths();
        own.any(|path| all.contains(path.as_str()))
    });
    let names: Vec<String> = touched.map(|it| format!("interface {}", it.name)).collect();
    all.extend(names);
    all.extend(changed);
    all
}

impl Series {
    fn new(name: String, harm: Harm, change: Option<String>) -> Self {
        Self {
            name,
            left: harm.open.clone(),
            did: Vec::new(),
            unmet: Vec::new(),
            shares: None,
            harm,
            change,
            spent: BTreeMap::new(),
            operations: Vec::new(),
            stage: Stage::Choose,
        }
    }

    /// The remedies that are left, in their order.
    #[must_use]
    pub fn options(&self) -> Vec<Choice> {
        let all = Choice::REMEDIES.into_iter();
        all.filter(|it| !self.spent.contains_key(it)).collect()
    }

    #[must_use]
    pub const fn is_over(&self) -> bool {
        matches!(self.stage, Stage::Over)
    }

    /// Whether only its documentation is left, which changes no code.
    fn is_settled(&self) -> bool {
        let telling = |it: &Operation| it.choice == Choice::Document;
        self.is_over()
            || self.options().is_empty() && self.stage == Stage::Choose && self.shares.is_none()
            || self.stage == Stage::Carry && self.operations.last().is_some_and(telling)
    }

    /// Where it lies, with all that its operations touch.
    fn may_meet(&self, other: &Self) -> bool {
        let own = std::iter::once(&self.harm.touches);
        let mut own = own.chain(self.operations.iter().map(|it| &it.touches));
        own.any(|it| meet(it, &other.harm.touches))
    }

    fn spend_all(&mut self, why: &str) {
        for choice in self.options() {
            self.spent.insert(choice, why.to_owned());
        }
    }

    /// No remedy follows any more: what is left gets documented.
    fn end(&mut self, why: &str) {
        self.spend_all(why);
        self.stage = Stage::Choose;
    }

    /// Each defect that it names anywhere.
    fn defects(&mut self) -> impl Iterator<Item = &mut Open> {
        let own = self.harm.open.iter_mut().chain(&mut self.left);
        let own = own.chain(&mut self.did);
        own.chain(self.operations.iter_mut().flat_map(|it| {
            let did = match &mut it.outcome {
                Some(Outcome::Harmful(all)) => &mut all[..],
                _ => &mut [],
            };
            it.targets.iter_mut().chain(&mut it.open).chain(did)
        }))
    }

    /// What is open and that nobody was told of yet.
    fn rest(&self) -> Vec<Open> {
        let told = self.operations.iter();
        let told = told.filter(|it| matches!(it.outcome, Some(Outcome::Documented(_))));
        let mut told: BTreeSet<_> = told.flat_map(|it| &it.targets).map(Open::key).collect();
        let open = self.left.iter().chain(&self.did);
        open.filter(|it| told.insert(it.key())).cloned().collect()
    }

    /// Whether it is about the defect of `one`, in whichever project.
    fn knows(&self, one: &Open) -> bool {
        let mut known = self.harm.open.iter().chain(&self.did);
        known.any(|it| it.key().0 == one.key().0)
    }

    /// Defects of it that were found again: each was taken away and is back, or is
    /// in another project too. None has a new choice.
    fn again(&mut self, harm: &Harm) -> Result<(), String> {
        let told = self.operations.iter();
        let told = told.filter(|it| it.choice == Choice::Document);
        let open = self.left.iter().chain(&self.did);
        let open: Vec<&Open> = open.chain(told.flat_map(|it| &it.targets)).collect();
        if let Some(known) = harm.open.iter().find(|it| !it.is_news(&open)) {
            let name = known.key().0;
            return Err(format!("{name} is a harm of {} already", self.name));
        }
        let open: BTreeSet<_> = open.into_iter().map(Open::key).collect();
        // It is still there, and private from now on.
        let is_told = |it: &&Open| open.contains(&it.key());
        let private: Vec<ItemId> = harm
            .open
            .iter()
            .filter(is_told)
            .map(|it| it.key().0.clone())
            .collect();
        let fresh = Harm {
            open: harm
                .open
                .iter()
                .filter(|it| !is_told(it))
                .cloned()
                .collect(),
            touches: harm.touches.clone(),
        };
        for one in self.defects().filter(|it| private.contains(it.key().0)) {
            one.finding.private = true;
        }
        if fresh.open.is_empty() {
            return Ok(());
        }
        let harm = &fresh;
        let is_own = |it: &&Open| self.harm.open.iter().any(|one| one.key() == it.key());
        let (back, other): (Vec<&Open>, Vec<&Open>) = harm.open.iter().partition(is_own);
        let other = Harm {
            open: other.into_iter().cloned().collect(),
            touches: harm.touches.clone(),
        };
        self.left.extend(back.into_iter().cloned());
        self.join(&other);
        if self.is_over() {
            self.end("it came back after its remedy");
        }
        Ok(())
    }

    /// Take `harm` in. Once an operation has begun, a remedy that follows is for it
    /// too, and else it is told of.
    fn join(&mut self, harm: &Harm) {
        self.harm.open.extend(harm.open.iter().cloned());
        if self.harm.touches.is_empty() || harm.touches.is_empty() {
            self.harm.touches.clear();
        } else {
            self.harm.touches.extend(harm.touches.iter().cloned());
        }
        let open = if self.operations.is_empty() {
            &mut self.left
        } else {
            &mut self.did
        };
        open.extend(harm.open.iter().cloned());
    }

    /// Keep with each defect what the check of operation `number` said of it in `failed`:
    /// the next remedy starts from there.
    fn fell_short(&mut self, number: u16, failed: &[&Held]) {
        for held in failed {
            let own = self.harm.open.iter_mut();
            for one in own.filter(|it| it.key() == (&held.defect, &held.project)) {
                if let Some(told) = &mut one.finding.told {
                    told.fell_short.push(FellShort {
                        cycle: LIMIT,
                        operation: Some(number),
                        why: held.why.clone(),
                        untold: held.untold,
                    });
                }
            }
            let own = self.harm.open.iter_mut();
            for one in own.filter(|it| *it.key().0 == held.defect) {
                one.finding.private |= held.private;
            }
        }
    }

    /// Whether nothing more happens to operation `at` and to what it did.
    fn is_final(&self, at: usize) -> bool {
        let recovery = self.operations.get(at + 1);
        match (&self.operations[at].outcome, recovery) {
            (None, _) => false,
            (Some(_), Some(next)) if next.choice.is_recovery() => !next.is_open(),
            (Some(Outcome::Harmful(_)), None) => self.stage != Stage::Recover,
            _ => true,
        }
    }

    /// What operation `at` of this series, a revert that is final, left of the harm
    /// `open`. What it never checked is left.
    fn left_of(&self, at: usize, open: &[Open]) -> Vec<Open> {
        let one = &self.operations[at];
        let is_back = self.operations.get(at + 1).is_some_and(|next| {
            next.choice == Choice::Undo && !matches!(next.outcome, Some(Outcome::Unlanded(_)))
        });
        let has = |all: &[Open], it: &Open| all.iter().any(|one| one.key() == it.key());
        let is_left = |it: &&Open| {
            is_back
                || matches!(one.outcome, Some(Outcome::Unlanded(_)))
                || has(&one.open, it)
                || !has(&one.targets, it)
        };
        open.iter().filter(is_left).cloned().collect()
    }

    /// Whether a defect that it has or had is private. What was said of all of them
    /// together can tell of that one.
    #[must_use]
    pub fn has_private(&self) -> bool {
        let of_operations = self.operations.iter().flat_map(|one| {
            let harmed = match &one.outcome {
                Some(Outcome::Harmful(what)) => &what[..],
                _ => &[],
            };
            one.targets.iter().chain(&one.open).chain(harmed)
        });
        let own = self.harm.open.iter().chain(&self.left).chain(&self.did);
        own.chain(of_operations).any(|it| it.finding.private)
    }

    /// What the last remedy did, while a recovery may still take it back.
    fn harmed(&self) -> &[Open] {
        let mut all = self.operations.iter().rev();
        let remedy = all.find(|it| !it.choice.is_recovery());
        match remedy.and_then(|it| it.outcome.as_ref()) {
            Some(Outcome::Harmful(what)) => what,
            _ => &[],
        }
    }

    /// What was tried and passed over, for whoever judges next and for the reader
    /// of the harm's disposition.
    #[must_use]
    pub fn history(&self) -> String {
        let all = self.lines().into_iter().map(|(_, it)| format!("- {it}\n"));
        all.collect()
    }

    /// Each line of its history, without the words of whoever judged and with them.
    fn lines(&self) -> Vec<(String, String)> {
        let mut all = Vec::new();
        for (choice, why) in &self.spent {
            let short = why.split(": ").next().unwrap_or_default();
            all.push((format!("`{choice}`: {short}"), format!("`{choice}`: {why}")));
        }
        for one in &self.operations {
            let (told, why) = match &one.outcome {
                None => ("under way", String::new()),
                Some(Outcome::Unlanded(why)) => ("changed nothing", why.clone()),
                Some(Outcome::Done) => ("did what it had to", String::new()),
                Some(Outcome::Failed(why)) => ("landed and failed", why.clone()),
                Some(Outcome::Harmful(what)) => {
                    let names: Vec<&str> = what.iter().map(|it| it.key().0.as_str()).collect();
                    ("landed and did serious harm", names.join(", "))
                }
                Some(Outcome::Documented(_)) => ("people are told", String::new()),
            };
            let prs = if one.prs.is_empty() {
                String::new()
            } else {
                format!(", {}", one.prs.join(", "))
            };
            let why = if why.is_empty() {
                why
            } else {
                format!(": {why}")
            };
            let of = format!("operation {}, `{}`", one.number, one.choice);
            all.push((format!("{of}: {told}"), format!("{of}{prs}: {told}{why}")));
        }
        all
    }
}

/// Where the whole resolution stands.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct State {
    /// `None` before the first inventory is frozen.
    pub series: Option<Vec<Series>>,
}

/// Why `choice` was passed over, by what `all` said of it.
fn passed(all: &[Weighed], choice: Choice) -> String {
    let opinions = all.iter().flat_map(|it| {
        let own = it.opinions.iter().filter(|it| it.choice == choice);
        own.map(|one| format!("{} by {}: {}", one.judgment.word(), it.by, one.why))
    });
    let judged = all
        .iter()
        .filter_map(|it| it.opinions.iter().find(|it| it.choice == choice));
    let mut words: Vec<&str> = judged.map(|it| it.judgment.word()).collect();
    words.sort_unstable();
    words.dedup();
    format!(
        "passed over as {}: {}",
        words.join(" or "),
        opinions.collect::<Vec<_>>().join("; ")
    )
}

impl State {
    fn all(&mut self) -> Result<&mut Vec<Series>, String> {
        let all = self.series.as_mut();
        all.ok_or_else(|| "the first inventory isn't frozen".to_owned())
    }

    fn at(&mut self, number: u16) -> Result<(&mut Series, usize), String> {
        for series in self.all()? {
            let own = series.operations.iter();
            if let Some(at) = own.clone().position(|it| it.number == number) {
                return if series.operations[at].is_open() {
                    Ok((series, at))
                } else {
                    Err(format!("operation {number} has ended already"))
                };
            }
        }
        Err(format!("nobody chose operation {number}"))
    }

    fn follow(&mut self, event: &Event) -> Result<(), String> {
        self.take(event)?;
        self.guard();
        self.share();
        if let Event::Judged { series, .. } = event {
            let own = self.series.iter_mut().flatten();
            let own = own.filter(|it| it.name == *series);
            for one in own.filter_map(|it| it.operations.last_mut()) {
                one.chosen = one.targets.len();
            }
        }
        Ok(())
    }

    /// Keep each defect private everywhere once it is private somewhere.
    fn guard(&mut self) {
        let all = self.series.iter_mut().flatten();
        let mut all: Vec<&mut Open> = all.flat_map(Series::defects).collect();
        let private: BTreeSet<ItemId> = (all.iter())
            .filter(|it| it.finding.private)
            .map(|it| it.key().0.clone())
            .collect();
        for one in &mut all {
            one.finding.private |= private.contains(one.finding.known_as());
        }
    }

    /// Give each series whose change is reverted for another one what came of it. Until
    /// that is settled, the revert has to take its harm away as well.
    fn share(&mut self) {
        let all = self.series.as_mut().map_or(&mut [][..], Vec::as_mut_slice);
        for at in 0..all.len() {
            let Some(number) = all[at].shares else {
                continue;
            };
            let harm = all[at].harm.open.clone();
            let place = all.iter().enumerate().find_map(|(at, it)| {
                let own = it.operations.iter().position(|it| it.number == number);
                own.map(|own| (at, own))
            });
            let Some((owner, own)) = place else {
                continue;
            };
            if all[owner].is_final(own) {
                let left = all[owner].left_of(own, &harm);
                let series = &mut all[at];
                series.shares = None;
                if left.is_empty() && series.did.is_empty() {
                    series.stage = Stage::Over;
                }
                series.left = left;
            } else if all[owner].operations[own].is_open() {
                let targets = &mut all[owner].operations[own].targets;
                for one in harm {
                    if !targets.iter().any(|it| it.key() == one.key()) {
                        targets.push(one);
                    }
                }
            }
        }
    }

    fn take(&mut self, event: &Event) -> Result<(), String> {
        match event {
            Event::Froze { harms } => self.freeze(harms),
            Event::Found { harm, change, of } => self.found(harm, change.as_deref(), *of),
            Event::Judged {
                series,
                weighed,
                touches,
                read,
            } => self.choose(series, weighed, (touches, read)),
            Event::Unlanded { number, why } => {
                filled(&format!("operation {number}"), "reason", why)?;
                let (series, at) = self.at(*number)?;
                let choice = series.operations[at].choice;
                if choice == Choice::Document {
                    return Err("a harm's documentation ends by what was written".to_owned());
                }
                series.operations[at].outcome = Some(Outcome::Unlanded(why.clone()));
                if choice.is_recovery() {
                    series.did.extend(series.harmed().to_vec());
                    series.end(&format!("the recovery couldn't be made: {why}"));
                } else {
                    series.spent.insert(choice, format!("unavailable: {why}"));
                    series.stage = Stage::Choose;
                }
                Ok(())
            }
            Event::Checked { .. } => self.checked(event),
            Event::Documented { number, writes } => self.told(*number, writes),
            Event::Again { number } => self.again(*number),
        }
    }

    fn again(&mut self, number: u16) -> Result<(), String> {
        let all = self.all()?;
        let next = next(all);
        let mut own = all.iter_mut().filter_map(|it| it.operations.last_mut());
        let one = own.find(|it| it.number == number);
        let one = one.ok_or_else(|| format!("operation {number} isn't under way"))?;
        if !one.may_go_on() {
            return Err(format!("operation {number} takes no other child"));
        }
        one.number = next;
        if let Some(Outcome::Documented(all)) = &one.outcome {
            let there = all
                .iter()
                .filter(|it| it.means == Means::Docs && it.there.is_ok());
            one.noted = there.map(|it| it.project.clone()).collect();
        }
        one.replaced += 1;
        Ok(())
    }

    fn told(&mut self, number: u16, writes: &[Write]) -> Result<(), String> {
        let all = self.all()?.iter_mut();
        let is_last = |it: &Series| it.operations.last().is_some_and(|it| it.number == number);
        let series = all.into_iter().find(|it| is_last(it) && !it.is_over());
        let series = series.ok_or_else(|| format!("operation {number} isn't under way"))?;
        let Some(one) = series.operations.last_mut() else {
            return Ok(());
        };
        if one.choice != Choice::Document {
            return Err(format!("operation {number} tells nobody of a harm"));
        }
        let there: Vec<&Write> = match &one.outcome {
            Some(Outcome::Documented(before)) => {
                before.iter().filter(|it| it.there.is_ok()).collect()
            }
            _ => Vec::new(),
        };
        if !there.iter().all(|it| writes.contains(it)) {
            return Err(format!("operation {number} takes back what was written"));
        }
        told_all(&one.targets, writes, &there)?;
        one.outcome = Some(Outcome::Documented(writes.to_vec()));
        if writes.iter().all(|it| it.there.is_ok()) {
            // What was found meanwhile is told next.
            series.stage = if series.rest().is_empty() {
                Stage::Over
            } else {
                Stage::Choose
            };
        }
        Ok(())
    }

    fn freeze(&mut self, harms: &[Harm]) -> Result<(), String> {
        if self.series.is_some() {
            return Err("the first inventory is frozen already".to_owned());
        }
        let open = harms.iter().flat_map(|it| &it.open);
        distinct("a harm", open.map(Open::key))?;
        // One defect in several projects is one harm.
        let names = harms.iter().flat_map(|it| {
            let names: BTreeSet<&ItemId> = it.open.iter().map(|it| it.key().0).collect();
            names
        });
        distinct("a defect", names)?;
        if harms.iter().any(|it| it.open.is_empty()) {
            return Err("a harm without a defect".to_owned());
        }
        let all = (1..).zip(harms);
        let all = all.map(|(at, it)| Series::new(format!("h{at}"), it.clone(), None));
        self.series = Some(all.collect());
        Ok(())
    }

    /// A later discovery has the revert of the change that brought it, and else is
    /// documented. A change that was reverted, or that is of this resolution, has
    /// no revert left.
    fn found(&mut self, harm: &Harm, change: Option<&str>, of: Option<u16>) -> Result<(), String> {
        let all = self.all()?;
        if harm.open.is_empty() {
            return Err("a harm without a defect".to_owned());
        }
        // A defect goes by its first name, whoever found it again.
        for series in all.iter_mut() {
            if let Some(known) = harm.open.iter().find(|it| series.knows(it)) {
                if !harm.open.iter().all(|it| series.knows(it)) {
                    let name = known.key().0;
                    return Err(format!("{name} is a harm of {} already", series.name));
                }
                return series.again(harm);
            }
        }
        let is_of = |it: &&mut Series| {
            let mut own = it.operations.iter();
            own.any(|it| of == Some(it.number))
                || change.is_some_and(|change| {
                    it.change.as_deref() == Some(change)
                        || it.operations.iter().any(|it| it.has(change))
                })
        };
        if let Some(series) = all.iter_mut().find(is_of) {
            if of.is_none() && series.change.as_deref() == change {
                series.join(harm);
            } else {
                series.did.extend(harm.open.iter().cloned());
            }
            if series.is_over() {
                series.end("it was found when the choices of its change were spent");
            }
            return Ok(());
        }
        let reverted = |it: &Operation| {
            let plans = plans(&it.weighed, it.choice).iter();
            let mut prs = plans.flat_map(|it| &it.reverts);
            it.choice == Choice::Revert && prs.any(|pr| Some(pr.as_str()) == change)
        };
        let of = all.iter().find_map(|it| {
            let at = it.operations.iter().position(reverted)?;
            Some((it.operations[at].number, it.is_final(at)))
        });
        let late = all.iter().filter(|it| it.name.starts_with('l')).count();
        let name = format!("l{}", late + 1);
        let mut series = Series::new(name, harm.clone(), change.map(str::to_owned));
        for choice in [Choice::Repair, Choice::Smaller, Choice::Off] {
            let why = "not for a harm that was found later";
            series.spent.insert(choice, why.to_owned());
        }
        if change.is_none() || of.is_some() {
            let why = if of.is_some() {
                "its change had its one revert"
            } else {
                "nobody can tell which change brought it"
            };
            series.spent.insert(Choice::Revert, why.to_owned());
        }
        series.shares = of.and_then(|(number, is_final)| (!is_final).then_some(number));
        all.push(series);
        Ok(())
    }

    fn choose(
        &mut self,
        name: &str,
        weighed: &[Weighed],
        (touches, read): (&BTreeSet<String>, &[Revision]),
    ) -> Result<(), String> {
        let all = self.all()?;
        let next = next(all);
        let series = all.iter_mut().find(|it| it.name == name);
        let series = series.ok_or_else(|| format!("`{name}` is no harm of the inventory"))?;
        let recovers = series.stage == Stage::Recover;
        if !recovers && series.stage != Stage::Choose {
            return Err(format!("nothing is to be chosen for {name}"));
        }
        let options = if recovers {
            Choice::RECOVERIES.to_vec()
        } else {
            series.options()
        };
        distinct("a negotiator", weighed.iter().map(|it| &it.by))?;
        if weighed.len() != 3 {
            return Err(format!("{} negotiators judged, not three", weighed.len()));
        }
        for one in weighed {
            one.check()?;
            let judged: Vec<Choice> = one.opinions.iter().map(|it| it.choice).collect();
            if judged != options || one.leaving.is_none() != recovers {
                return Err(format!(
                    "{} has not judged what is left for {name}, and only that",
                    one.by
                ));
            }
        }
        let best = chosen(weighed, &options);
        let due = best.or_else(|| (!recovers).then_some(Choice::Document));
        let before = |it: &&Choice| best.is_none_or(|best| **it < best);
        if !recovers {
            for one in options.iter().filter(before) {
                series.spent.insert(*one, passed(weighed, *one));
            }
        }
        let Some(choice) = due else {
            let why: Vec<String> = options.iter().map(|it| passed(weighed, *it)).collect();
            series.did.extend(series.harmed().to_vec());
            series.end(&format!("no recovery was possible: {}", why.join(". ")));
            return Ok(());
        };
        let reverts = plans(weighed, choice).iter().flat_map(|it| &it.reverts);
        let reverts: BTreeSet<&String> = reverts.collect();
        if choice == Choice::Revert
            && let Some(change) = series.change.as_ref().filter(|it| !reverts.contains(it))
        {
            return Err(format!(
                "{name} is of {change}, and its revert leaves that out"
            ));
        }
        let targets = match choice {
            Choice::Document => series.rest(),
            _ if recovers => series.harmed().to_vec(),
            _ => series.harm.open.clone(),
        };
        if choice == Choice::Document {
            for one in weighed.iter().filter_map(|it| it.leaving.as_ref()) {
                let has = |it: &&Open| one.notes.iter().any(|note| note.project == it.project);
                if let Some(other) = targets.iter().find(|it| !has(it)) {
                    return Err(format!("nobody said what {} is told", other.project));
                }
            }
        }
        series.operations.push(Operation {
            number: next,
            choice,
            targets,
            weighed: weighed.to_vec(),
            touches: touches.clone(),
            read: read.to_vec(),
            prs: Vec::new(),
            outcome: None,
            open: Vec::new(),
            chosen: 0,
            replaced: 0,
            noted: Vec::new(),
        });
        series.stage = Stage::Carry;
        // A change has one revert, whoever asked for it.
        for other in all.iter_mut().filter(|it| it.name != name) {
            let is_gone = other.change.as_ref().is_some_and(|it| reverts.contains(it));
            if choice == Choice::Revert && is_gone && !other.spent.contains_key(&Choice::Revert) {
                let why = format!("its change was reverted for {name}");
                other.spent.insert(Choice::Revert, why);
                other.shares = Some(next);
            }
        }
        Ok(())
    }

    fn checked(&mut self, event: &Event) -> Result<(), String> {
        let Event::Checked {
            number,
            prs,
            conditions,
            unmet,
            regressions,
        } = event
        else {
            return Ok(());
        };
        let (series, at) = self.at(*number)?;
        let one = &mut series.operations[at];
        if one.choice == Choice::Document {
            return Err("a harm's documentation has no such check".to_owned());
        }
        if prs.is_empty() {
            return Err(format!("the check of operation {number} is of no change"));
        }
        let came: BTreeSet<_> = one.targets[one.chosen..].iter().map(Open::key).collect();
        let mut owed: BTreeSet<(&ItemId, &str)> = one.targets.iter().map(Open::key).collect();
        for held in conditions {
            filled(held.defect.as_str(), "reason", &held.why)?;
            if !owed.remove(&(&held.defect, &held.project)) {
                return Err(format!(
                    "operation {number} had not to take {} away in {}",
                    held.defect, held.project
                ));
            }
        }
        // Another series can have come to share the revert after its check began.
        let unseen: BTreeSet<_> = owed.intersection(&came).copied().collect();
        if let Some((defect, project)) = owed.difference(&unseen).next() {
            return Err(format!("nobody checked {defect} in {project}"));
        }
        distinct("a regression", regressions.iter().map(Open::key))?;
        let failed: Vec<&Held> = conditions.iter().filter(|it| !it.done).collect();
        let is_failed = |it: &&Open| {
            let mut all = failed.iter();
            all.any(|one| (&one.defect, one.project.as_str()) == it.key())
                || unseen.contains(&it.key())
        };
        let mut open: Vec<Open> = one.targets.iter().filter(is_failed).cloned().collect();
        for one in &mut open {
            let mut all = failed.iter().filter(|it| it.private);
            one.finding.private |= all.any(|it| it.defect == *one.key().0);
        }
        let why = failed.iter().map(|it| format!("{}: {}", it.defect, it.why));
        let why = why.collect::<Vec<_>>().join("; ");
        prs.clone_into(&mut one.prs);
        one.outcome = Some(if !regressions.is_empty() {
            Outcome::Harmful(regressions.clone())
        } else if failed.is_empty() {
            Outcome::Done
        } else {
            Outcome::Failed(why)
        });
        one.open.clone_from(&open);
        let choice = one.choice;
        unmet.clone_into(&mut series.unmet);
        let judged: BTreeSet<_> = one.targets.iter().map(Open::key).collect();
        series.did.retain(|it| !judged.contains(&it.key()));
        if choice.is_recovery() {
            // The remedy may be gone as well, and all of the harm back.
            series.left.clone_from(&series.harm.open);
            if open.is_empty() && regressions.is_empty() {
                series.stage = Stage::Choose;
            } else {
                series.did.extend(open);
                series.did.extend(regressions.iter().cloned());
                series.end("the recovery of the last remedy failed, and none follows");
            }
            return Ok(());
        }
        series.spent.insert(choice, "tried".to_owned());
        series.fell_short(*number, &failed);
        let is_left = |it: &&Open| open.iter().any(|one| one.key() == it.key());
        series.left = (series.harm.open.iter().filter(is_left).cloned()).collect();
        if !regressions.is_empty() {
            series.stage = Stage::Recover;
        } else if !series.left.is_empty() {
            series.stage = Stage::Choose;
        } else if series.did.is_empty() {
            series.stage = Stage::Over;
        } else {
            series.end("the harm is gone, and what its remedies did is left");
        }
        Ok(())
    }
}

/// Refuse a disposition that leaves out one of its writes, done or outstanding.
/// What is private in a project is told there by its file alone: one text speaks of
/// all that is left there. That text may be private though no defect is.
///
/// `there` was written before, maybe when nobody knew that it is private.
fn told_all(targets: &[Open], writes: &[Write], there: &[&Write]) -> Result<(), String> {
    let projects: BTreeSet<&str> = targets.iter().map(|it| &*it.project).collect();
    for one in writes {
        let (Ok(text) | Err(text)) = &one.there;
        filled(&one.project, "write", text)?;
        if !projects.contains(&*one.project) {
            return Err(format!("nothing is left in {}", one.project));
        }
    }
    for project in projects {
        let own = writes.iter().filter(|it| it.project == project);
        let mut own: Vec<&Write> = own.collect();
        let mut left = targets.iter().filter(|it| it.project == project);
        let private = left.any(|it| it.finding.private);
        for one in there
            .iter()
            .filter(|it| private && it.means != Means::Private)
        {
            if let Some(at) = own.iter().position(|it| it == one) {
                own.remove(at);
            }
        }
        let mut means: Vec<Means> = own.iter().map(|it| it.means).collect();
        means.sort();
        if means != [Means::Private] && (private || means != [Means::Issue, Means::Docs]) {
            return Err(format!(
                "in {project} a harm is told by an issue and a note in the docs or, when it is private, by its file alone, not by {means:?}"
            ));
        }
    }
    Ok(())
}

impl Resolution {
    #[must_use]
    pub fn new(epic: &str) -> Self {
        Self {
            place: Place {
                unit: Unit::Resolution {
                    check: "ledger".to_owned(),
                },
                ..operation(epic, 0)
            },
            events: Vec::new(),
        }
    }

    /// Where it stands.
    ///
    /// # Errors
    /// An event that doesn't follow from those before it.
    pub fn state(&self) -> Result<State, String> {
        let mut state = State::default();
        for event in &self.events {
            state.follow(event)?;
        }
        Ok(state)
    }

    /// The operations whose result was checked, in the order of their checks.
    pub fn checked(&self) -> impl Iterator<Item = u16> + '_ {
        self.events.iter().filter_map(|event| match event {
            Event::Checked { number, .. } => Some(*number),
            _ => None,
        })
    }

    /// Add `events`, all or none.
    ///
    /// # Errors
    /// One that doesn't follow.
    pub fn with(mut self, events: impl IntoIterator<Item = Event>) -> Result<Self, String> {
        self.events.extend(events);
        self.state()?;
        Ok(self)
    }
}

impl Record for Resolution {
    const KIND: &'static str = "review-epic-resolution";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.place.check()?;
        self.state().map(drop)
    }
}

impl State {
    /// Whether every harm has its disposition.
    #[must_use]
    pub fn is_over(&self) -> bool {
        let all = self.series.as_ref();
        all.is_some_and(|it| it.iter().all(Series::is_over))
    }

    /// Each defect that it was ever about, by its first name: every harm, and all that
    /// an operation did.
    #[must_use]
    pub fn known(&self) -> BTreeSet<ItemId> {
        let mut all: Vec<Series> = self.series.clone().unwrap_or_default();
        let all = all.iter_mut().flat_map(Series::defects);
        all.map(|it| it.key().0.clone()).collect()
    }

    /// Whether the defect of this first name is open, or people were told of it.
    #[must_use]
    pub fn is_open(&self, defect: &ItemId) -> bool {
        self.open().any(|it| it.key().0 == defect)
    }

    fn open(&self) -> impl Iterator<Item = &Open> {
        self.series.iter().flatten().flat_map(|it| {
            let running = it.operations.iter();
            let running = running.filter(|it| it.choice == Choice::Document || it.is_open());
            let targets = running.flat_map(|it| &it.targets);
            it.left.iter().chain(&it.did).chain(targets)
        })
    }

    /// What of `all` it doesn't know as open yet: a defect, another project of one, or
    /// that one is private.
    #[must_use]
    pub fn news(&self, mut all: Vec<Open>) -> Vec<Open> {
        let open: Vec<&Open> = self.open().collect();
        all.retain(|it| it.is_news(&open));
        all
    }

    /// All that may begin or go on now, at the same time.
    ///
    /// A harm waits for each one before it that it can meet, until no code changes
    /// for that one any more. An operation also waits for an earlier one that it
    /// can meet, since a plan may touch more than its harm.
    #[must_use]
    pub fn due(&self) -> Vec<Due<'_>> {
        let all = self.series.as_deref().unwrap_or_default();
        let open: Vec<&Operation> = (all.iter())
            .flat_map(|it| &it.operations)
            .filter(|it| it.is_open() && it.choice != Choice::Document)
            .collect();
        let mut due = Vec::new();
        for (at, series) in all.iter().enumerate() {
            let waits = |it: &Series| !it.is_settled() && it.may_meet(series);
            match series.stage {
                Stage::Over => {}
                // Its change is being reverted for another one.
                Stage::Choose if series.shares.is_some() => {}
                Stage::Carry => {
                    if let Some(own) = series.operations.last() {
                        let earlier = |it: &&&Operation| it.number < own.number;
                        let mut before = open.iter().filter(earlier);
                        if own.choice == Choice::Document
                            || !before.any(|it| meet(&it.touches, &own.touches))
                        {
                            due.push(Due::Carry {
                                series,
                                operation: own,
                            });
                        }
                    }
                }
                Stage::Recover => due.push(Due::Ask {
                    series,
                    open: series.harmed().to_vec(),
                    also: Vec::new(),
                    options: Choice::RECOVERIES.to_vec(),
                    leaving: false,
                }),
                Stage::Choose => {
                    if series.is_settled() || !all[..at].iter().any(waits) {
                        let is_left = |it: &Open| {
                            series.options().is_empty()
                                || series.left.iter().any(|one| one.key() == it.key())
                        };
                        let (open, also) = series.rest().into_iter().partition(is_left);
                        due.push(Due::Ask {
                            series,
                            open,
                            also,
                            options: series.options(),
                            leaving: true,
                        });
                    }
                }
            }
        }
        due
    }

    /// What the end of the epic has to know and to disclose.
    #[must_use]
    pub fn account(&self) -> Account {
        let mut account = Account {
            frozen: self.series.is_some(),
            ..Account::default()
        };
        for series in self.series.iter().flatten() {
            account.add(series);
        }
        account
    }
}

/// The resolution as the epic's end reads it. Nothing in it has the text of what is
/// private.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Account {
    /// Whether the first inventory is there.
    pub frozen: bool,
    /// Everything that isn't finished, by name.
    pub open: Vec<String>,
    /// Every harm and regression that stays.
    pub left: Vec<LeftHarm>,
    /// How each harm ended that no whole repair took away.
    pub settled: Vec<String>,
}

/// One defect that stays, in one project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeftHarm {
    pub name: String,
    pub project: String,
    pub severity: Severity,
    pub private: bool,
    /// Whether a remedy brought it.
    pub regression: bool,
    /// Its title, unless it is private.
    pub what: Option<String>,
    /// Where people are told of it.
    pub told: Vec<String>,
    /// The exit criteria that stay unmet.
    pub unmet: Vec<String>,
}

impl Account {
    fn add(&mut self, series: &Series) {
        let names: BTreeSet<&str> = (series.harm.open.iter())
            .map(|it| it.key().0.as_str())
            .collect();
        let of = format!(
            "{} ({})",
            series.name,
            names.into_iter().collect::<Vec<_>>().join(", ")
        );
        match series.stage {
            Stage::Over => {}
            Stage::Choose => self.open.push(series.shares.map_or_else(
                || format!("{of}: its next choice"),
                |number| format!("{of}: operation {number}, which reverts its change"),
            )),
            Stage::Recover => self
                .open
                .push(format!("{of}: the recovery of its last remedy")),
            Stage::Carry => {
                for one in series.operations.iter().filter(|it| it.is_open()) {
                    self.open
                        .push(format!("{of}: operation {}, `{}`", one.number, one.choice));
                }
            }
        }
        for one in &series.operations {
            let Some(Outcome::Documented(writes)) = &one.outcome else {
                continue;
            };
            for write in writes {
                if let Err(why) = &write.there {
                    self.open.push(format!(
                        "{of}: {} in {} is outstanding: {why}",
                        write.means.word(),
                        write.project
                    ));
                }
            }
            let leaving = one.weighed.iter().filter_map(|it| it.leaving.as_ref());
            let unmet = leaving.flat_map(|it| &it.unmet).chain(&series.unmet);
            let unmet: BTreeSet<&String> = unmet.collect();
            let unmet: Vec<String> = unmet.into_iter().cloned().collect();
            for open in &one.targets {
                let finding = &open.finding;
                let own = writes.iter().filter(|it| it.project == open.project);
                let is_private =
                    finding.private || own.clone().any(|it| it.means == Means::Private);
                let mut harm = series.harm.open.iter();
                let told = finding.told.as_ref().filter(|_| !is_private);
                self.left.push(LeftHarm {
                    name: open.key().0.to_string(),
                    project: open.project.clone(),
                    severity: finding.severity,
                    private: is_private,
                    regression: !harm.any(|it| it.key().0 == open.key().0),
                    what: told.map(|it| it.title.clone()),
                    told: own.filter_map(|it| it.there.clone().ok()).collect(),
                    unmet: unmet.clone(),
                });
            }
        }
        if series.is_over() && series.operations.is_empty() {
            let why = series.spent.get(&Choice::Revert);
            self.settled.extend(why.map(|why| format!("{of}: {why}")));
        }
        if series.is_over()
            && let Some(last) = series.operations.last()
        {
            if !series.unmet.is_empty() {
                let unmet = series.unmet.join(", ");
                self.settled
                    .push(format!("{of}: `{}`, unmet: {unmet}", last.choice));
            } else if last.choice != Choice::Repair {
                self.settled.push(format!("{of}: `{}`", last.choice));
            }
        }
    }
}

/// The PRs of `landed` that were built on each: those of the steps that a PR's step
/// blocks, through others too. `blocked_by` names the blockers of a step.
#[must_use]
pub fn built_on(
    landed: &[(String, String, String)],
    blocked_by: &BTreeMap<String, Vec<String>>,
) -> Vec<Landed> {
    let below = |step: &str| {
        let mut all: BTreeSet<&str> = BTreeSet::new();
        let mut open = vec![step];
        while let Some(step) = open.pop() {
            for (other, blockers) in blocked_by {
                if blockers.iter().any(|it| reference_step(it).0 == step) && all.insert(other) {
                    open.push(other);
                }
            }
        }
        all
    };
    let each = landed.iter().map(|(pr, project, step)| {
        let steps = below(step);
        let built = landed.iter().filter(|(_, _, it)| steps.contains(&**it));
        Landed {
            pr: pr.clone(),
            project: project.clone(),
            step: step.clone(),
            below: built.map(|(pr, ..)| pr.clone()).collect(),
        }
    });
    each.collect()
}

#[cfg(test)]
mod tests;
