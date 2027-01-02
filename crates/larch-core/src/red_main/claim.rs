//! The one claim on the repair of a red default branch.
//!
//! A repository has one record of it. Whoever changes the record writes it by
//! compare-and-swap, so of two sessions one wins and the other reads again.
//! This module decides what the next record is; it reads and writes nothing.

use super::{ANY, FailureKey, MAX_FAILURE_KEYS, RedRun, shown};
use crate::implement_epic::forge;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// How long an owner on another machine may stay silent.
pub const CLAIM_STALE_AFTER_MINUTES: u64 = 60;
const RECORD_VERSION: u32 = 1;
/// With [`MAX_FAILURE_KEYS`] this bounds the record.
const MAX_INCIDENTS: usize = 20;
const MAX_MERGES: usize = 20;
/// An older larch reads no record with more of them, or with a longer name.
const MAX_WORKFLOWS: usize = 10;
/// In bytes.
pub const MAX_WORKFLOW_NAME: usize = 100;
/// Those that await an update of their issue; the rest wait in `incidents`.
const MAX_ENDED: usize = 2 * MAX_INCIDENTS;

/// The record. Without an owner nobody repairs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    version: u32,
    /// For the name of a repair's branch, so none is used twice. An owner is
    /// known by its token alone, because others can raise this too.
    pub generation: u32,
    /// The incident that names this generation's branch, also once it is over.
    lead: Option<String>,
    pub owner: Option<Owner>,
    pub repair: Repair,
    /// The failures whose issues are open.
    pub incidents: Vec<Incident>,
    /// Those that are over, until their issues say so. Whoever comes next does
    /// that if the session that ended them couldn't.
    pub ended: Vec<Ended>,
}

/// An incident that nobody has to repair any more.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ended {
    pub incident: Incident,
    /// The run that proves its repair. Without one its issue stays open as an
    /// ordinary one.
    pub proof: Option<u64>,
}

impl Default for Claim {
    fn default() -> Self {
        Self {
            version: RECORD_VERSION,
            generation: 0,
            lead: None,
            owner: None,
            repair: Repair::Working,
            incidents: Vec::new(),
            ended: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    /// The hash of a token that only the owner's machine has.
    pub token: String,
    pub skill: Skill,
    /// The owner's last call, in seconds since 1970.
    pub seen: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Skill {
    Implement,
    Design,
    ImplementEpic,
}

/// How far the repair is.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Repair {
    Working,
    /// Ready, but whoever made it may not merge.
    Waiting {
        change: Change,
        /// An owner who may merge has taken it, so nobody else does.
        taken: bool,
    },
    /// The merge is asked for, and GitHub hasn't said how it ended.
    Submitted {
        change: Change,
    },
    /// Merged. A finished run that contains the commit decides.
    Verifying {
        merge_commit: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub number: u64,
    pub head: String,
}

/// One attempt of a run. Later ones are greater.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    pub run: u64,
    pub attempt: u32,
}

impl From<&RedRun> for Seen {
    /// The newest attempt that can have failed: this one, or the one before
    /// when this one has no result. Only its order counts.
    fn from(red: &RedRun) -> Self {
        let later = u32::from(!red.is_final());
        Self {
            run: red.run.database_id,
            attempt: red.run.attempt.saturating_sub(later),
        }
    }
}

/// One failure with an issue of its own.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Incident {
    /// Never changes, whoever owns the repair. The issue's marker holds it.
    pub id: String,
    pub issue: Option<u64>,
    pub failures: Vec<Failure>,
    /// The newest red run with it. An older one proves nothing about it.
    pub seen: Seen,
    pub first_red: String,
    pub last_green: Option<String>,
    /// The oldest run with it.
    pub began: u64,
    /// The change that the owner makes is for it too. The owner sets this when
    /// the change is ready; what fails later isn't repaired by it.
    pub in_repair: bool,
    /// Its merged repairs. A run with all proves it if it is green, and proves
    /// them wrong if the failure is in it again.
    pub merge_commits: Vec<String>,
    /// The newest red run with it of each workflow. Each of these workflows has
    /// to prove the repair.
    #[serde(default)]
    pub workflows: BTreeMap<String, Seen>,
}

/// A [`FailureKey`] in the record: hashes to compare, and names to show.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    job: String,
    test: String,
    shown_job: String,
    shown_test: String,
}

impl From<&FailureKey> for Failure {
    fn from(key: &FailureKey) -> Self {
        let compared = |name: &str, scope: &str| {
            if name == ANY {
                ANY.to_owned()
            } else {
                short_hash(&format!("{scope}\n{name}"))
            }
        };
        let scope = if key.is_unique { "" } else { &key.job };
        Self {
            job: compared(&key.job, ""),
            test: compared(&key.test, scope),
            shown_job: shown(&key.job),
            shown_test: shown(&key.test),
        }
    }
}

impl Failure {
    /// The name in one bounded line without secrets.
    #[must_use]
    pub fn display(&self) -> String {
        if self.job == ANY {
            "more failures than are listed".to_owned()
        } else if self.test == ANY {
            self.shown_job.clone()
        } else {
            format!("{}: {}", self.shown_job, self.shown_test)
        }
    }

    /// What an issue holds to be compared with a later failure.
    #[must_use]
    pub fn token(&self) -> String {
        format!("{}.{}", self.job, self.test)
    }

    /// The failure of a [`Self::token`], without its names.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        let (job, test) = token.split_once('.')?;
        let is_sound = |name: &str| name == ANY || is_hash(name);
        (is_sound(job) && is_sound(test)).then(|| Self {
            job: job.to_owned(),
            test: test.to_owned(),
            shown_job: String::new(),
            shown_test: String::new(),
        })
    }

    /// Whether `self` surely names what `other` names. A whole job or a list cut
    /// short doesn't name one of its tests.
    #[must_use]
    pub fn names(&self, other: &Self) -> bool {
        self.test == other.test && (self.test != ANY || self.job == other.job)
    }

    /// Whether the name of its job begins with `beginning`, or it is any job.
    pub(super) fn is_named(&self, beginning: &str) -> bool {
        self.job == ANY || self.shown_job.starts_with(beginning)
    }

    /// Whether it failed in the job named `job`, or in any.
    pub(super) fn is_of(&self, job: &str) -> bool {
        self.job == ANY || self.job == short_hash(&format!("\n{job}"))
    }

    /// Whether two readings can be of one failure. A test may run in another
    /// job next time, as in another shard.
    fn meets(&self, other: &Self) -> bool {
        let any = |one: &str, two: &str| one == ANY || two == ANY;
        if any(&self.test, &other.test) {
            return self.job == other.job || any(&self.job, &other.job);
        }
        self.test == other.test
    }
}

impl Incident {
    fn meets(&self, failure: &Failure) -> bool {
        self.failures.iter().any(|own| own.meets(failure))
    }

    /// Add `more` failures, for which no repair was made. Too many become the
    /// one that can be any.
    fn join(&mut self, more: Vec<Failure>) {
        self.in_repair = false;
        self.merge_commits.clear();
        self.failures.extend(more);
        if self.failures.len() > MAX_FAILURE_KEYS {
            self.failures = vec![Failure::from(&FailureKey::any())];
        }
    }

    fn see(&mut self, seen: Seen, workflow: &str) {
        // The others prove the repair without one that has no place.
        if self.workflows.contains_key(workflow) || self.workflows.len() < MAX_WORKFLOWS {
            let newest = self.workflows.entry(workflow.to_owned()).or_insert(seen);
            *newest = seen.max(*newest);
        }
        self.seen = self.seen.max(seen);
        self.began = self.began.min(seen.run);
    }

    /// Whether nobody can tell any more what its repairs were made for, or
    /// which they all are. Then a person has to close its issue.
    fn is_beyond_proof(&self) -> bool {
        self.failures.iter().any(|failure| failure.job == ANY)
            || self.merge_commits.len() >= MAX_MERGES
    }

    fn add_merge(&mut self, commit: &str) {
        let known = self.merge_commits.iter().any(|own| own == commit);
        if !known && !self.is_beyond_proof() {
            self.merge_commits.push(commit.to_owned());
        }
    }

    /// Whether a run that contains `contained` contains every repair.
    fn is_contained(&self, contained: &BTreeSet<&str>) -> bool {
        self.merge_commits.len() < MAX_MERGES
            && self
                .merge_commits
                .iter()
                .all(|commit| contained.contains(commit.as_str()))
    }

    /// Whether each workflow that was red has a green run with all `commits`.
    fn is_proven(&self, proofs: &BTreeMap<String, Proof>, commits: &[String]) -> bool {
        // A very old record names none.
        !self.workflows.is_empty()
            && self.workflows.keys().all(|name| {
                let has_all = |proof: &Proof| {
                    let (_, contained) = proof.of(&self.id);
                    !proof.lost.contains(&self.id)
                        && commits.iter().all(|one| contained.contains(one))
                };
                proofs.get(name).is_some_and(has_all)
            })
    }

    /// Whether the only failed run succeeded when it was run again.
    fn is_retried(&self, proofs: &BTreeMap<String, Proof>) -> bool {
        !self.workflows.is_empty()
            && self.workflows.keys().all(|name| {
                proofs.get(name).is_some_and(|proof| {
                    proof.retried && self.began == proof.seen.run && self.seen.run == proof.seen.run
                })
            })
    }

    fn is_sound(&self) -> bool {
        let mut commits = self
            .merge_commits
            .iter()
            .chain(&self.last_green)
            .chain([&self.first_red]);
        let mut names = self
            .failures
            .iter()
            .flat_map(|failure| [&failure.job, &failure.test]);
        is_hash(&self.id)
            && commits.all(|text| is_commit(text))
            && names.all(|name| name == ANY || is_hash(name))
            && self.merge_commits.len() <= MAX_MERGES
            && self.failures.len() <= MAX_FAILURE_KEYS
            && self.workflows.len() <= MAX_WORKFLOWS
            && self
                .workflows
                .keys()
                .all(|name| name.len() <= MAX_WORKFLOW_NAME)
    }
}

fn is_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `text` is of the kind that [`short_hash`] gives.
fn is_hash(text: &str) -> bool {
    text.len() == 32 && is_hex(text)
}

/// Whether `text` is a whole commit id, and no name that moves.
fn is_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && is_hex(text)
}

/// The hash by which a token or a name is compared.
#[must_use]
pub fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(16)
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

impl Claim {
    /// Read a record, `None` for one that this larch doesn't understand or
    /// would never write. Whoever may write to the repository can change it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut claim = serde_json::from_str::<Self>(text)
            .ok()
            .filter(Self::is_sound)?;
        let ended = claim.ended.iter_mut().map(|one| &mut one.incident);
        for incident in claim.incidents.iter_mut().chain(ended) {
            for failure in &mut incident.failures {
                failure.shown_job = shown(&failure.shown_job);
                failure.shown_test = shown(&failure.shown_test);
            }
        }
        Some(claim)
    }

    fn is_sound(&self) -> bool {
        let owner = self
            .owner
            .as_ref()
            .is_none_or(|owner| is_hash(&owner.token));
        let repair = match &self.repair {
            Repair::Working => true,
            Repair::Waiting { change, .. } | Repair::Submitted { change } => {
                is_commit(&change.head)
            }
            Repair::Verifying { merge_commit } => is_commit(merge_commit),
        };
        self.version == RECORD_VERSION
            && self.lead.as_deref().is_none_or(is_hash)
            && owner
            && repair
            && self.incidents.len() <= MAX_INCIDENTS
            && self.incidents.iter().all(Incident::is_sound)
            && self.ended.len() <= MAX_ENDED
            && self.ended.iter().all(|one| one.incident.is_sound())
    }

    /// The commits whose presence in the run of a reading [`decide`] asks for.
    #[must_use]
    pub fn merge_commits(&self) -> BTreeSet<&str> {
        let verifying = match &self.repair {
            Repair::Verifying { merge_commit } => Some(merge_commit),
            _ => None,
        };
        let earlier = self.incidents.iter().flat_map(|one| &one.merge_commits);
        earlier.chain(verifying).map(String::as_str).collect()
    }

    /// The record's text.
    ///
    /// # Errors
    /// When a value can't be written as JSON.
    pub fn render(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Take out the failures of a workflow that has no run any more, or of a check
    /// that is gone, because nothing can prove their repair.
    fn end_lost(&mut self, proofs: &BTreeMap<String, Proof>) -> Vec<Incident> {
        let is_lost = |one: &mut Incident| {
            let mut names = one.workflows.keys();
            let is_lost = |proof: &Proof| proof.lost.contains(&one.id);
            one.workflows.is_empty() || names.any(|name| proofs.get(name).is_none_or(is_lost))
        };
        self.incidents.extract_if(.., is_lost).collect()
    }

    /// Add what is new in `keys`.
    ///
    /// What is new joins the oldest incident that it meets. Those that meet none
    /// become one new incident. An incident that may have failed in a run with
    /// its repair loses that proof, so that its issue stays open.
    fn add(
        &mut self,
        red: &RedRun,
        (keys, is_unread): (&BTreeSet<FailureKey>, bool),
        contained: &BTreeSet<&str>,
        id: &str,
    ) {
        let seen = Seen::from(red);
        let workflow = &red.run.workflow_name;
        let pending_failed = matches!(&self.repair, Repair::Verifying { merge_commit }
            if contained.contains(merge_commit.as_str()));
        let mut unmet = Vec::new();
        // Without its log a job that failed before in this workflow is no new failure,
        // and no repair starts over for it. Any job beside it may only repeat that one,
        // as a gate does, and waits for a look that reads the log.
        let before: BTreeSet<String> = { self.incidents.iter() }
            .filter(|incident| is_unread && incident.workflows.contains_key(workflow))
            .flat_map(|incident| incident.failures.iter().map(|own| own.job.clone()))
            .collect();
        let all: Vec<Failure> = keys.iter().map(Failure::from).collect();
        let is_before = |own: &Failure| own.test == ANY && before.contains(&own.job);
        let has_before = all.iter().any(is_before);
        for failure in all {
            if has_before && failure.test == ANY && !is_before(&failure) {
                continue;
            }
            let known = |incident: &Incident| incident.failures.contains(&failure);
            let mut is_new = !is_before(&failure) && !self.incidents.iter().any(known);
            let mut is_met = false;
            for incident in &mut self.incidents {
                if !incident.meets(&failure) {
                    continue;
                }
                is_met = true;
                incident.see(seen, workflow);
                if incident.is_contained(contained) {
                    incident.merge_commits.clear();
                }
                if pending_failed {
                    incident.in_repair = false;
                }
                if std::mem::take(&mut is_new) {
                    incident.join(vec![failure.clone()]);
                }
            }
            if !is_met {
                unmet.push(failure);
            }
        }
        if unmet.is_empty() {
            return;
        }
        if self.incidents.len() >= MAX_INCIDENTS
            && let Some(last) = self.incidents.last_mut()
        {
            last.see(seen, workflow);
            last.join(unmet);
            return;
        }
        let mut incident = Incident {
            id: id.to_owned(),
            issue: None,
            failures: Vec::new(),
            seen,
            first_red: red.first_red.clone(),
            last_green: red.last_green.clone(),
            began: seen.run,
            in_repair: false,
            merge_commits: Vec::new(),
            workflows: BTreeMap::from([(workflow.clone(), seen)]),
        };
        incident.join(unmet);
        self.incidents.push(incident);
    }

    /// Remember that `incident` is over. The oldest goes when there are too
    /// many; its issue then stays as it is.
    pub fn end(&mut self, incident: Incident, proof: Option<u64>) {
        if self.ended.len() >= MAX_ENDED {
            self.ended.remove(0);
        }
        self.ended.push(Ended { incident, proof });
    }

    /// Whether the record says nothing, so that it can be removed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.owner.is_none() && self.incidents.is_empty() && self.ended.is_empty()
    }

    /// Whether the session with `token` owns the repair.
    #[must_use]
    pub fn is_owned_by(&self, token: &str) -> bool {
        let owner = self.owner.as_ref();
        owner.is_some_and(|owner| owner.token == token)
    }

    /// The branch of the repair that the owner makes. No other repair has this
    /// name, and it stays while the failures it is for change.
    #[must_use]
    pub fn branch(&self) -> Option<String> {
        let lead = self.lead.as_ref()?;
        Some(format!(
            "larch/red-main-{}-{}",
            &lead[..12],
            self.generation
        ))
    }

    /// Give the next repair a branch of its own.
    pub(super) fn renew_branch(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.lead = self.incidents.first().map(|one| one.id.clone());
    }

    /// Have the repair made anew, in a branch of its own. What was made for it before
    /// is no longer of it.
    pub(super) fn start_over(&mut self) {
        self.repair = Repair::Working;
        self.renew_branch();
        for incident in &mut self.incidents {
            incident.in_repair = false;
        }
    }

    fn give_to(&mut self, me: &Me<'_>) {
        self.renew_branch();
        self.owner = Some(me.owner());
    }
}

/// The record as read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredClaim {
    /// The commit that a change must still find.
    pub commit: String,
    pub text: String,
}

/// Where the record is. Gone while main is green and nobody repairs.
pub const CLAIM_REF: &str = "refs/larch-repair/v1";

/// The records of a forge whose API can't change a ref by compare-and-swap, by
/// the address of the project's repository.
#[derive(Clone, Copy, Debug)]
pub struct ClaimStore {
    pub read: fn(&str) -> Result<Option<StoredClaim>, forge::Failure>,
    /// Replace the record of commit `before` by `after`, or remove it.
    pub write: WriteClaim,
}

pub type WriteClaim =
    fn(url: &str, before: Option<&str>, after: Option<&str>) -> Result<ClaimWrite, forge::Failure>;

/// What became of a change of the record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimWrite {
    Written,
    /// Somebody else changed it first. Read it again.
    Lost,
    /// It was removed, but GitHub didn't say by whose change. What the caller
    /// does after a removal must bear being done twice.
    Gone,
    /// This login may not write to the repository.
    Refused(String),
}

/// The session that asks.
#[derive(Clone, Copy, Debug)]
pub struct Me<'a> {
    /// The hash of the token it has, or gets if it wins.
    pub token: &'a str,
    pub skill: Skill,
    pub may_merge: bool,
    /// This machine proves that the owner's process has ended.
    pub owner_gone: bool,
    /// Its next repair of what has an issue begins later, so it leaves the claim to
    /// others until then.
    pub waits: bool,
    /// For a new incident: random, and of the kind that [`short_hash`] gives.
    pub incident: &'a str,
    /// In seconds since 1970.
    pub now: i64,
}

impl Me<'_> {
    fn owner(&self) -> Owner {
        Owner {
            token: self.token.to_owned(),
            skill: self.skill,
            seen: self.now,
        }
    }
}

/// The green run of a workflow, and what it can prove.
#[derive(Clone, Debug)]
pub struct Proof {
    pub seen: Seen,
    /// The failed run itself succeeded when GitHub's own failure was run
    /// again, so nothing is left to repair.
    pub retried: bool,
    /// Those of [`Claim::merge_commits`] that the run contains.
    pub contained: BTreeSet<String>,
    /// The ids of the incidents that it can't prove, nor any later one.
    pub lost: BTreeSet<String>,
    /// `seen` and `contained` of the incidents that have results of their own, by
    /// their ids.
    pub own: BTreeMap<String, (Seen, BTreeSet<String>)>,
}

impl Proof {
    /// When the results that prove `incident` ended, and what they contain.
    fn of(&self, incident: &str) -> (Seen, &BTreeSet<String>) {
        let own = self.own.get(incident);
        own.map_or((self.seen, &self.contained), |(seen, contained)| {
            (*seen, contained)
        })
    }
}

/// What main's newest runs with a result say.
#[derive(Clone, Copy, Debug)]
pub enum Reading<'a> {
    /// No workflow is red. By name, those with a green run.
    Green(&'a BTreeMap<String, Proof>),
    Red {
        red: &'a RedRun,
        keys: &'a BTreeSet<FailureKey>,
        /// A log couldn't be read now, so `keys` can name its job as a whole.
        is_unread: bool,
        /// Those of [`Claim::merge_commits`] that the run contains.
        contained: &'a BTreeSet<&'a str>,
    },
}

impl Reading<'_> {
    /// Whether it says something about `claim`. A run that is tried again says
    /// nothing before it ends, and an older one nothing about a failure that was
    /// seen since.
    fn decides(self, claim: &Claim) -> bool {
        match self {
            Self::Green(proofs) => {
                let is_newer = |one: &Incident| {
                    let mut reds = one.workflows.iter();
                    reds.all(|(name, red)| {
                        let proof = proofs.get(name);
                        proof.is_none_or(|proof| proof.of(&one.id).0 > *red)
                    })
                };
                claim.incidents.iter().all(is_newer)
            }
            Self::Red { red, .. } => red.is_final(),
        }
    }

    /// Whether the runs that judge the repair of `claim` contain its merge.
    fn contains(self, claim: &Claim, merge: &str) -> bool {
        match self {
            Self::Green(proofs) => {
                let mut repaired = claim.incidents.iter().filter(|one| one.in_repair);
                let has = |proof: &Proof| {
                    let mut own = proof.own.values();
                    proof.contained.contains(merge) || own.any(|own| own.1.contains(merge))
                };
                proofs.values().any(has)
                    && repaired.all(|one| one.is_proven(proofs, &[merge.to_owned()]))
            }
            Self::Red { contained, .. } => contained.contains(merge),
        }
    }
}

/// What the session does now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Answer {
    /// Main is green and nothing is left to do.
    Green,
    /// This session repairs, before anything else.
    Mine,
    /// This session's repair is merged, and its run isn't finished.
    Verifying,
    /// Somebody else is at it.
    Claimed,
}

/// The answer, and the record to write first where it changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    pub answer: Answer,
    pub record: Option<Claim>,
    /// Incidents whose repair is proven, for [`Claim::ended`].
    pub resolved: Vec<Incident>,
    /// Incidents that nobody repairs any more although no repair is proven.
    /// Main is green, so they may be flaky: their issues stay open and say so.
    pub unproven: Vec<Incident>,
}

/// Decide what the session does.
///
/// The caller has asked GitHub about the change of a `Waiting` or `Submitted`
/// record and put the outcome into it.
#[must_use]
pub fn decide(claim: &Claim, reading: Reading<'_>, me: &Me<'_>) -> Decision {
    let mut next = claim.clone();
    let mine = claim
        .owner
        .as_ref()
        .is_some_and(|owner| owner.token == me.token);
    // A time far in the future is as wrong as one long ago.
    let silent = |owner: &Owner| {
        me.owner_gone || me.now.abs_diff(owner.seen) >= CLAIM_STALE_AFTER_MINUTES * 60
    };
    let free = !mine && claim.owner.as_ref().is_none_or(silent);
    if mine {
        next.owner = Some(me.owner());
    }
    let mut unproven = match reading {
        Reading::Green(proofs) if free => next.end_lost(proofs),
        _ => Vec::new(),
    };
    if !unproven.is_empty() && next.incidents.is_empty() {
        // No run is left that could show its merge.
        next.repair = Repair::Working;
    }
    let decides = reading.decides(&next);
    // Nor does a run say anything about a repair that it doesn't contain.
    let mut verified = false;
    if let Repair::Verifying { merge_commit } = &claim.repair
        && decides
        && reading.contains(&next, merge_commit)
    {
        verified = true;
        for incident in &mut next.incidents {
            if std::mem::take(&mut incident.in_repair) {
                incident.add_merge(merge_commit);
            }
        }
        next.repair = Repair::Working;
        next.renew_branch();
    }
    if let Reading::Red {
        red,
        keys,
        is_unread,
        contained,
    } = reading
    {
        next.add(red, (keys, is_unread), contained, me.incident);
    }
    let mut resolved = Vec::new();
    let held = if mine { Answer::Mine } else { Answer::Claimed };
    // A failure without an issue is a new one, which waits for nothing.
    let waits = me.waits && !mine && next.incidents.iter().all(|one| one.issue.is_some());
    let answer = match (&mut next.repair, reading) {
        (Repair::Verifying { .. }, _) if mine => Answer::Verifying,
        // Only GitHub's answer ends a submission, whoever waits for it.
        (Repair::Verifying { .. } | Repair::Submitted { .. }, _) => held,
        (Repair::Waiting { taken, .. }, Reading::Red { .. }) => {
            if !waits && me.may_merge && (mine || free || !*taken) {
                *taken = true;
                if !mine {
                    next.give_to(me);
                }
                Answer::Mine
            } else {
                held
            }
        }
        (Repair::Working, Reading::Red { .. }) => {
            if free && !waits {
                next.give_to(me);
                Answer::Mine
            } else {
                held
            }
        }
        (_, Reading::Green(_)) if !decides => held,
        (Repair::Working | Repair::Waiting { .. }, Reading::Green(proofs)) => {
            let is_proven = |one: &mut Incident| {
                (one.is_retried(proofs) || !one.merge_commits.is_empty())
                    && one.merge_commits.len() < MAX_MERGES
                    && one.is_proven(proofs, &one.merge_commits)
            };
            resolved = next.incidents.extract_if(.., is_proven).collect();
            // A living owner goes on with the others that can be proven.
            let ended = next.incidents.extract_if(.., |incident| {
                (free && incident.merge_commits.is_empty())
                    || ((free || verified) && incident.is_beyond_proof())
            });
            unproven.extend(ended);
            if free || (next.incidents.is_empty() && (verified || !resolved.is_empty())) {
                next.owner = None;
                next.repair = Repair::Working;
            }
            if mine && next.owner.is_some() {
                Answer::Mine
            } else {
                Answer::Green
            }
        }
    };
    Decision {
        answer,
        record: (next != *claim).then_some(next),
        resolved,
        unproven,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Answer, Change, Claim, Decision, Failure, Incident, Me, Proof, Repair, Seen, Skill,
    };
    use crate::{
        WorkflowRun,
        red_main::{FailureKey, RedRun},
    };
    use std::collections::{BTreeMap, BTreeSet};

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccc";
    const NEW: &str = "dddddddddddddddddddddddddddddddd";
    const BAD: &str = "badbadbadbadbadbadbadbadbadbadbadbadbad0";
    const GOOD: &str = "600d600d600d600d600d600d600d600d600d600d";
    const FIX: &str = "f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1";
    const HEAD: &str = "eadeadeadeadeadeadeadeadeadeadeadeadead0";

    #[test]
    fn each_failure_is_proven_by_the_workflows_that_had_it() {
        const BOTH: &[&str] = &["CI", "Second"];
        // The repair of the first failure is merged. For each workflow: its run,
        // and whether that contains the repair.
        for (workflows, first, second, proven, answer) in [
            (BOTH, Some((8, true)), Some((9, true)), true, Answer::Green),
            (
                BOTH,
                Some((8, true)),
                Some((9, false)),
                false,
                Answer::Verifying,
            ),
            // It has no run any more.
            (BOTH, Some((8, true)), None, false, Answer::Verifying),
            (
                &BOTH[..1],
                Some((8, true)),
                Some((9, false)),
                true,
                Answer::Green,
            ),
            (&BOTH[..1], Some((8, true)), None, true, Answer::Green),
            // Older than the failure.
            (
                BOTH,
                Some((8, true)),
                Some((6, true)),
                false,
                Answer::Verifying,
            ),
        ] {
            let mut claim = claimed();
            let seen = claim.incidents[0].seen;
            claim.incidents[0].in_repair = true;
            claim.incidents[0].workflows = workflows
                .iter()
                .map(|name| ((*name).to_owned(), seen))
                .collect();
            claim.repair = Repair::Verifying {
                merge_commit: FIX.to_owned(),
            };
            let proofs = [("CI", first), ("Second", second)].into_iter();
            let proofs = proofs.filter_map(|(name, run)| {
                let (run, has_fix) = run?;
                let proof = Proof {
                    lost: BTreeSet::new(),
                    seen: Seen { run, attempt: 1 },
                    retried: false,
                    contained: has_fix.then(|| FIX.to_owned()).into_iter().collect(),
                    own: BTreeMap::new(),
                };
                Some((name.to_owned(), proof))
            });
            let proofs = proofs.collect();
            let green = super::decide(&claim, super::Reading::Green(&proofs), &me(A, 2));
            assert_eq!(
                !green.resolved.is_empty(),
                proven,
                "{workflows:?} {second:?}"
            );
            assert_eq!(green.answer, answer, "{workflows:?} {second:?}");
            // Somebody else, once the owner is gone.
            let is_lost = workflows.len() == 2 && second.is_none();
            let later = super::decide(&claim, super::Reading::Green(&proofs), &me(B, 500));
            assert_eq!(
                !later.unproven.is_empty(),
                is_lost,
                "{workflows:?} {second:?}"
            );
            if is_lost {
                assert_eq!(later.answer, Answer::Green);
                assert_eq!(later.record.expect("a record").owner, None);
            }
        }
    }

    #[test]
    fn a_workflow_that_is_gone_takes_no_proof_from_another() {
        let mut claim = claimed();
        let seen = claim.incidents[0].seen;
        claim.incidents[0].in_repair = true;
        let mut lost = claim.incidents[0].clone();
        lost.id = B.to_owned();
        lost.workflows = BTreeMap::from([("Second".to_owned(), seen)]);
        claim.incidents.push(lost);
        claim.repair = Repair::Verifying {
            merge_commit: FIX.to_owned(),
        };
        for has_fix in [false, true] {
            let proof = Proof {
                lost: BTreeSet::new(),
                seen: Seen { run: 8, attempt: 1 },
                retried: false,
                contained: has_fix.then(|| FIX.to_owned()).into_iter().collect(),
                own: BTreeMap::new(),
            };
            let proofs = BTreeMap::from([("CI".to_owned(), proof)]);
            let green = super::decide(&claim, super::Reading::Green(&proofs), &me(B, 500));
            assert_eq!(green.unproven, claim.incidents[1..]);
            assert_eq!(green.resolved.len(), usize::from(has_fix));
            let next = green.record.expect("a record");
            assert_eq!(next.incidents.is_empty(), has_fix);
            assert_eq!(next.repair == Repair::Working, has_fix);
        }
    }

    #[test]
    fn a_record_that_names_no_workflow_is_read_and_proven_by_none() {
        let claim = claimed();
        let text = claim.render().expect("JSON");
        let named = serde_json::to_string(&claim.incidents[0].workflows).expect("JSON");
        let old = text.replace(&format!(",\"workflows\":{named}"), "");
        assert_ne!(old, text);
        let read = Claim::parse(&old).expect("read");
        assert_eq!(read.incidents[0].workflows, BTreeMap::new());
        let proof = Proof {
            lost: BTreeSet::new(),
            seen: Seen { run: 9, attempt: 1 },
            retried: true,
            contained: BTreeSet::new(),
            own: BTreeMap::new(),
        };
        let proofs = BTreeMap::from([("CI".to_owned(), proof)]);
        let green = |now| super::decide(&read, super::Reading::Green(&proofs), &me(B, now));
        assert_eq!(green(1).resolved, []);
        let late = green(100_000);
        assert_eq!((late.unproven.len(), late.resolved.len()), (1, 0));
    }

    /// What the runs of `CI` alone say.
    #[derive(Clone, Copy)]
    enum Reading<'a> {
        Green {
            seen: Seen,
            retried: bool,
        },
        Red {
            red: &'a RedRun,
            keys: &'a BTreeSet<FailureKey>,
        },
    }

    fn decide(
        claim: &Claim,
        reading: Reading<'_>,
        contained: &BTreeSet<&str>,
        me: &Me<'_>,
    ) -> Decision {
        match reading {
            Reading::Green { seen, retried } => {
                let contained = contained.iter().map(ToString::to_string).collect();
                let proof = Proof {
                    lost: BTreeSet::new(),
                    seen,
                    retried,
                    contained,
                    own: BTreeMap::new(),
                };
                let proofs = BTreeMap::from([("CI".to_owned(), proof)]);
                super::decide(claim, super::Reading::Green(&proofs), me)
            }
            Reading::Red { red, keys } => {
                let reading = super::Reading::Red {
                    red,
                    keys,
                    is_unread: false,
                    contained,
                };
                super::decide(claim, reading, me)
            }
        }
    }

    const GREEN: Reading<'static> = Reading::Green {
        seen: Seen { run: 8, attempt: 1 },
        retried: false,
    };

    fn me(token: &'static str, minutes: i64) -> Me<'static> {
        Me {
            token,
            skill: Skill::Implement,
            may_merge: true,
            owner_gone: false,
            waits: false,
            incident: NEW,
            now: minutes * 60,
        }
    }

    fn red() -> RedRun {
        RedRun {
            run: WorkflowRun {
                database_id: 7,
                status: "completed".to_owned(),
                conclusion: Some("failure".to_owned()),
                head_sha: BAD.to_owned(),
                event: "push".to_owned(),
                workflow_name: "CI".to_owned(),
                attempt: 1,
            },
            first_red: BAD.to_owned(),
            last_green: Some(GOOD.to_owned()),
        }
    }

    fn on_red(claim: &Claim, tests: &[&str], contains: &[&str], me: &Me<'_>) -> Decision {
        let keys: BTreeSet<_> = tests
            .iter()
            .map(|test| FailureKey {
                job: "tests".to_owned(),
                test: (*test).to_owned(),
                is_unique: true,
            })
            .collect();
        let red = red();
        decide(
            claim,
            Reading::Red {
                red: &red,
                keys: &keys,
            },
            &contains.iter().copied().collect(),
            me,
        )
    }

    /// The record after `a` claimed the failure of test `x` at minute 0.
    fn claimed() -> Claim {
        let first = on_red(&Claim::default(), &["x"], &[], &me(A, 0));
        assert_eq!(first.answer, Answer::Mine);
        first.record.expect("a claim is written")
    }

    /// `claim` once a change for all its incidents is merged as `commit`.
    fn verifying(mut claim: Claim, commit: &str) -> Claim {
        for incident in &mut claim.incidents {
            incident.in_repair = true;
        }
        claim.repair = Repair::Verifying {
            merge_commit: commit.to_owned(),
        };
        claim
    }

    fn change() -> Change {
        Change {
            number: 9,
            head: HEAD.to_owned(),
        }
    }

    #[test]
    fn failures_meet_by_test_or_by_a_job_that_names_none() {
        let failure = |job: &str, test: &str| {
            Failure::from(&FailureKey {
                job: job.to_owned(),
                test: test.to_owned(),
                is_unique: true,
            })
        };
        let one = failure("a", "x");
        let whole = failure("a", "*");
        assert!(one.meets(&one) && one.meets(&whole) && whole.meets(&one));
        assert!(!one.meets(&failure("a", "y")) && !whole.meets(&failure("b", "*")));
        assert!(one.meets(&failure("another shard", "x")));
        assert!(!whole.meets(&failure("b", "x")));
        let target = |job: &str| {
            Failure::from(&FailureKey {
                job: job.to_owned(),
                test: "test".to_owned(),
                is_unique: false,
            })
        };
        assert!(target("a").meets(&target("a")) && !target("a").meets(&target("b")));
    }

    #[test]
    fn the_loser_of_a_race_reads_the_winners_claim() {
        let claim = claimed();
        assert_eq!((claim.generation, claim.incidents.len()), (1, 1));
        let loser = on_red(&claim, &["x"], &[], &me(B, 0));
        assert_eq!(loser.answer, Answer::Claimed);
        // Looking is no sign of life of the owner.
        assert_eq!(loser.record, None);
        assert_eq!(Claim::parse(&claim.render().expect("JSON")), Some(claim));
    }

    #[test]
    fn a_silent_or_ended_owner_is_followed_and_its_issue_kept() {
        let claim = claimed();
        assert_eq!(
            on_red(&claim, &["x"], &[], &me(B, 59)).answer,
            Answer::Claimed
        );
        let gone = Me {
            owner_gone: true,
            ..me(B, 1)
        };
        for next in [me(B, 60), gone] {
            let taken = on_red(&claim, &["x"], &[], &next);
            let record = taken.record.expect("taken over");
            assert_eq!((taken.answer, record.generation), (Answer::Mine, 2));
            assert_eq!(record.incidents, claim.incidents);
            // The first owner comes back and is the owner no more.
            let back = Me {
                now: next.now + 60,
                ..me(A, 0)
            };
            assert_eq!(on_red(&record, &["x"], &[], &back).answer, Answer::Claimed);
        }
        let renewed = on_red(&claim, &["x"], &[], &me(A, 59))
            .record
            .expect("renewed");
        assert_eq!(
            on_red(&renewed, &["x"], &[], &me(B, 60)).answer,
            Answer::Claimed
        );
    }

    #[test]
    fn new_failures_join_the_incident_they_meet_or_get_their_own() {
        let more = on_red(&claimed(), &["x", "y"], &[], &me(B, 1));
        let two = more.record.expect("a second incident");
        assert_eq!(more.answer, Answer::Claimed);
        assert_eq!(two.owner, claimed().owner, "the same owner, not renewed");
        assert_eq!(two.incidents.len(), 2);
        // A job that names no test may hide more, so the oldest takes it.
        let whole = on_red(&two, &["*"], &[], &me(B, 1)).record.expect("more");
        let counts = whole.incidents.iter().map(|one| one.failures.len());
        assert_eq!(counts.collect::<Vec<_>>(), [2, 1]);
        assert_eq!(on_red(&whole, &["*"], &[], &me(B, 1)).record, None);
    }

    #[test]
    fn only_a_run_with_the_repair_verifies_it() {
        let merged = verifying(claimed(), FIX);
        // Older results change nothing, and nobody starts again.
        let early = on_red(&merged, &["x"], &[], &me(B, 500));
        assert_eq!((early.answer, early.record), (Answer::Claimed, None));
        assert_eq!(
            on_red(&merged, &["x"], &[], &me(A, 1)).answer,
            Answer::Verifying
        );
        let older = decide(&merged, GREEN, &BTreeSet::new(), &me(B, 500));
        assert_eq!((older.record, older.resolved.len()), (None, 0));

        let green = decide(&merged, GREEN, &BTreeSet::from([FIX]), &me(B, 1));
        let ended = green.record.expect("ended");
        let repaired = Incident {
            merge_commits: vec![FIX.to_owned()],
            in_repair: false,
            ..merged.incidents[0].clone()
        };
        assert_eq!(
            (green.answer, green.resolved),
            (Answer::Green, vec![repaired])
        );
        assert_eq!((ended.owner, ended.generation), (None, 2));

        let other = on_red(&merged, &["z"], &[FIX], &me(A, 1))
            .record
            .expect("red again");
        assert_eq!(
            (&other.repair, other.incidents.len()),
            (&Repair::Working, 2)
        );
        assert_eq!(
            other.generation, 2,
            "the next repair has a branch of its own"
        );
        // A later run without that merge proves nothing.
        let gone = me(B, 500);
        let elsewhere = decide(&other, GREEN, &BTreeSet::new(), &gone);
        assert_eq!(
            (elsewhere.resolved, &elsewhere.unproven[..]),
            (vec![], &other.incidents[1..])
        );
        assert_eq!(other.merge_commits(), BTreeSet::from([FIX]));
        let whole = decide(&other, GREEN, &other.merge_commits(), &gone);
        assert_eq!(whole.resolved, other.incidents[..1]);
    }

    #[test]
    fn a_run_older_than_the_failure_proves_nothing() {
        let old = Reading::Green {
            seen: Seen { run: 6, attempt: 1 },
            retried: false,
        };
        let late = decide(&claimed(), old, &BTreeSet::new(), &me(B, 500));
        assert_eq!((late.answer, late.record), (Answer::Claimed, None));
        assert_eq!(late.resolved, []);
    }

    #[test]
    fn a_record_that_larch_would_not_write_is_refused_or_cleaned() {
        let sound = claimed().render().expect("JSON");
        for (from, to) in [
            (r#""version":1"#, r#""version":2"#),
            (r#""generation":1"#, r#""generation":4294967296"#),
            (BAD, "main"),
            (A, "sk-aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ] {
            assert!(sound.contains(from), "{sound}");
            assert_eq!(Claim::parse(&sound.replace(from, to)), None, "{to}");
        }
        let last = sound.replace(r#""generation":1"#, r#""generation":4294967295"#);
        let last = Claim::parse(&last).expect("the last generation");
        let next = on_red(&last, &["x"], &[], &me(B, 500))
            .record
            .expect("taken");
        assert_eq!(Claim::parse(&next.render().expect("JSON")), Some(next));
        let secret = format!("ghp_{}", "a".repeat(36));
        let long = format!(r#""shown_test":"a\n{secret}{}""#, "y".repeat(400));
        let text = sound.replace(r#""shown_test":"x""#, &long);
        assert_ne!(text, sound);
        let read = Claim::parse(&text).expect("cleaned");
        let name = &read.incidents[0].failures[0].shown_test;
        assert!(!name.contains(&secret) && !name.contains('\n'), "{name}");
        assert!(name.chars().count() <= 160, "{name}");

        // Nobody owns the repair for ever by a wrong clock.
        let ahead = sound.replace(r#""seen":0"#, &format!(r#""seen":{}"#, i64::MAX));
        let ahead = Claim::parse(&ahead).expect("read");
        assert_ne!(ahead, claimed());
        assert_eq!(on_red(&ahead, &["x"], &[], &me(B, 1)).answer, Answer::Mine);
    }

    #[test]
    fn the_record_stays_bounded_and_loses_no_failure() {
        let mut claim = claimed();
        for id in 0..40 {
            let (test, incident) = (format!("t{id}"), format!("{id:032x}"));
            let observer = Me {
                incident: &incident,
                ..me(B, 1)
            };
            if let Some(next) = on_red(&claim, &[&test], &[], &observer).record {
                claim = next;
            }
        }
        let ids: BTreeSet<_> = claim.incidents.iter().map(|one| &one.id).collect();
        assert_eq!((claim.incidents.len(), ids.len()), (20, 20));
        assert_eq!(
            Claim::parse(&claim.render().expect("JSON")).as_ref(),
            Some(&claim)
        );
        let many: Vec<_> = (100..160).map(|id| format!("t{id}")).collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        let claim = on_red(&claim, &many, &[], &me(B, 1)).record.expect("added");
        let whole = on_red(&Claim::default(), &many, &[], &me(A, 0))
            .record
            .expect("new");
        assert_eq!(whole.incidents[0].failures.len(), 1);
        let last = claim.incidents.last().expect("one");
        assert_eq!(last.failures.len(), 1);
        assert_eq!(
            (&*last.failures[0].test, &*last.failures[0].display()),
            ("*", "more failures than are listed")
        );
        // Even so a further failure is named.
        let lint = BTreeSet::from([FailureKey {
            job: "lint".to_owned(),
            test: "*".to_owned(),
            is_unique: false,
        }]);
        let reading = Reading::Red {
            red: &red(),
            keys: &lint,
        };
        let next = decide(&claim, reading, &BTreeSet::new(), &me(B, 1));
        let next = next.record.expect("another job");
        let last = next.incidents.last().expect("one");
        assert_eq!(last.failures[1].display(), "lint");
    }

    #[test]
    fn a_submitted_merge_is_never_repaired_beside() {
        let sent = Claim {
            repair: Repair::Submitted { change: change() },
            ..claimed()
        };
        let late = on_red(&sent, &["x"], &[], &me(B, 500));
        assert_eq!((late.answer, late.record), (Answer::Claimed, None));
        // Another failure is kept for the owner.
        let other = on_red(&sent, &["z"], &[], &me(B, 1)).record.expect("kept");
        assert_eq!((&other.repair, other.incidents.len()), (&sent.repair, 2));
    }

    #[test]
    fn a_ready_repair_goes_to_whoever_may_merge() {
        let ready = Claim {
            repair: Repair::Waiting {
                change: change(),
                taken: false,
            },
            ..claimed()
        };
        let designer = Me {
            may_merge: false,
            ..me(B, 500)
        };
        assert_eq!(
            on_red(&ready, &["x"], &[], &designer).answer,
            Answer::Claimed
        );
        let adopted = on_red(&ready, &["x"], &[], &me(B, 1));
        let record = adopted.record.expect("adopted");
        assert_eq!((adopted.answer, record.generation), (Answer::Mine, 2));
        let taken = Repair::Waiting {
            change: change(),
            taken: true,
        };
        assert_eq!(record.repair, taken, "the change stays the same");
        // Nobody takes it from an owner who reviews it.
        let third = on_red(&record, &["x"], &[], &me(C, 2));
        assert_eq!((third.answer, third.record), (Answer::Claimed, None));
        assert_eq!(
            on_red(&record, &["x"], &[], &me(C, 61)).answer,
            Answer::Mine
        );
    }

    #[test]
    fn green_without_a_repair_closes_no_issue() {
        let claim = claimed();
        let alive = decide(&claim, GREEN, &BTreeSet::new(), &me(B, 1));
        assert_eq!((alive.answer, alive.record), (Answer::Green, None));
        // It may be a flaky test, so its owner goes on.
        assert_eq!(
            decide(&claim, GREEN, &BTreeSet::new(), &me(A, 1)).answer,
            Answer::Mine
        );
        let ended = decide(&claim, GREEN, &BTreeSet::new(), &me(B, 60));
        assert_eq!(
            (ended.resolved, ended.unproven),
            (vec![], claim.incidents.clone())
        );
        assert_eq!(ended.record.expect("released").owner, None);
        let retry_of = |run| Reading::Green {
            seen: Seen { run, attempt: 2 },
            retried: true,
        };
        // The retry of another run says nothing of this failure.
        let other = decide(&claim, retry_of(8), &BTreeSet::new(), &me(A, 1));
        assert_eq!((other.answer, other.resolved), (Answer::Mine, vec![]));
        let retried = decide(&claim, retry_of(7), &BTreeSet::new(), &me(A, 1));
        assert_eq!(
            (retried.answer, retried.resolved),
            (Answer::Green, claim.incidents)
        );
        let nothing = decide(&Claim::default(), GREEN, &BTreeSet::new(), &me(B, 0));
        assert_eq!((nothing.answer, nothing.record), (Answer::Green, None));
    }

    #[test]
    fn a_repair_is_proven_by_its_own_merge_and_the_later_ones() {
        const LATER: &str = "2222222222222222222222222222222222222222";
        let first = verifying(claimed(), FIX);
        let other = on_red(&first, &["z"], &[FIX], &me(A, 1))
            .record
            .expect("other");

        // Its owner goes on with the other failure, and the first one ends.
        let green = decide(&other, GREEN, &BTreeSet::from([FIX]), &me(A, 2));
        assert_eq!(green.resolved, other.incidents[..1]);
        assert_eq!(green.answer, Answer::Mine);
        let kept = green.record.expect("kept");
        assert_eq!(kept.incidents, other.incidents[1..]);
        assert!(kept.branch().is_some());
        assert_eq!(kept.branch(), other.branch(), "its branch has begun");

        // A history without the first repair proves the second alone.
        let second = verifying(other, LATER);
        assert_eq!(second.merge_commits(), BTreeSet::from([FIX, LATER]));
        let green = decide(&second, GREEN, &BTreeSet::from([LATER]), &me(A, 2));
        assert_eq!(green.resolved.len(), 1);
        assert_eq!(green.resolved[0].failures, second.incidents[1].failures);

        // One repaired too often to remember every merge is closed by hand.
        let mut often = second;
        for id in 0..30 {
            often.incidents[0].add_merge(&format!("{id:040x}"));
        }
        let all = often.clone();
        let green = decide(&often, GREEN, &all.merge_commits(), &me(A, 2));
        assert_eq!(green.resolved.len(), 1);
        assert_eq!(green.unproven.len(), 1);
        assert_eq!(green.unproven[0].merge_commits.len(), 20);
    }

    /// What `test` failing in `run` makes of `claim`.
    fn after(claim: &Claim, run: WorkflowRun, test: &str, contained: &[&str]) -> Claim {
        let red = RedRun { run, ..red() };
        let keys = BTreeSet::from([FailureKey {
            job: "tests".to_owned(),
            test: test.to_owned(),
            is_unique: test != "*",
        }]);
        let reading = Reading::Red {
            red: &red,
            keys: &keys,
        };
        let contained = contained.iter().copied().collect();
        let next = decide(claim, reading, &contained, &me(A, 1)).record;
        next.expect("changed")
    }

    fn numbered(run: u64) -> WorkflowRun {
        WorkflowRun {
            database_id: run,
            ..red().run
        }
    }

    fn tried_again(run: u64, status: &str) -> WorkflowRun {
        WorkflowRun {
            status: status.to_owned(),
            conclusion: (status == "completed").then(|| "cancelled".to_owned()),
            attempt: 2,
            ..numbered(run)
        }
    }

    /// The failures that a green run with the repair closes.
    fn closes(claim: &Claim, run: u64, attempt: u32, retried: bool) -> Vec<String> {
        let reading = Reading::Green {
            seen: Seen { run, attempt },
            retried,
        };
        let green = decide(claim, reading, &BTreeSet::from([FIX]), &me(A, 2));
        let all = green.resolved.iter().flat_map(|one| &one.failures);
        all.map(Failure::display).collect()
    }

    #[test]
    fn a_repair_proves_only_what_it_was_made_for() {
        // Seen in the retry of the repair's own run, before that ends well.
        let early = after(
            &verifying(claimed(), FIX),
            tried_again(8, "in_progress"),
            "z",
            &[FIX],
        );
        assert_eq!(closes(&early, 9, 1, false), ["tests: x"]);
        // The failure is back with the repair in the run, tried again or not.
        let merged = after(&verifying(claimed(), FIX), numbered(8), "z", &[FIX]);
        assert_eq!(closes(&merged, 9, 1, false), ["tests: x"]);
        for run in [numbered(9), tried_again(9, "completed")] {
            let again = after(&merged, run, "x", &[FIX]);
            assert_eq!(closes(&again, 10, 1, false), Vec::<String>::new());
        }
        // It may be among the failures of a job that names none.
        let whole = after(&merged, numbered(9), "*", &[FIX]);
        assert_eq!(closes(&whole, 10, 1, false), Vec::<String>::new());
        // Or among more failures than are kept, in whatever job.
        let many = RedRun {
            run: numbered(9),
            ..red()
        };
        let reading = Reading::Red {
            red: &many,
            keys: &BTreeSet::from([FailureKey::any()]),
        };
        let many = decide(&merged, reading, &BTreeSet::from([FIX]), &me(A, 1));
        let many = many.record.expect("added");
        assert_eq!(closes(&many, 10, 1, false), Vec::<String>::new());
        // And a repair of so many proves nothing.
        let many = verifying(many, FIX);
        let reading = Reading::Green {
            seen: Seen {
                run: 10,
                attempt: 1,
            },
            retried: false,
        };
        let green = decide(&many, reading, &BTreeSet::from([FIX]), &me(A, 2));
        let resolved = green.resolved.iter().flat_map(|one| &one.failures);
        assert_eq!(
            resolved.map(Failure::display).collect::<Vec<_>>(),
            ["tests: z"]
        );
        let unproven = green.unproven.iter().flat_map(|one| &one.failures);
        assert!(unproven.map(|one| &one.job).any(|job| job == "*"));
        assert_eq!(green.answer, Answer::Green, "its owner is free");
        // It is back in the repair's own run, whose retry was cancelled.
        let own = tried_again(8, "completed");
        let own = after(&verifying(claimed(), FIX), own, "x", &[FIX]);
        assert_eq!(closes(&own, 9, 1, false), Vec::<String>::new());
        // What an incident gets later is not repaired.
        let mut full = merged;
        full.incidents.swap(0, 1);
        full.incidents
            .splice(0..0, vec![full.incidents[0].clone(); 18]);
        let over = after(&full, numbered(9), "new", &[FIX]);
        assert_eq!(over.incidents.len(), 20);
        assert_eq!(closes(&over, 10, 1, false), Vec::<String>::new());
    }

    #[test]
    fn a_retry_closes_only_what_no_other_run_has_shown() {
        let first = after(&Claim::default(), numbered(8), "*", &[]);
        assert_eq!(closes(&first, 8, 2, true), ["tests"]);
        let earlier = after(&first, numbered(7), "x", &[]);
        assert_eq!(closes(&earlier, 8, 2, true), Vec::<String>::new());
        let later = after(&claimed(), numbered(8), "*", &[]);
        assert_eq!(closes(&later, 8, 2, true), Vec::<String>::new());
    }

    #[test]
    fn a_run_that_is_tried_again_or_older_ends_no_verification() {
        let merged = verifying(claimed(), FIX);
        let fix = BTreeSet::from([FIX]);
        let mut retried = red();
        retried.run.status = "in_progress".to_owned();
        retried.run.conclusion = None;
        retried.run.attempt = 2;
        let failure = FailureKey {
            job: "tests".to_owned(),
            test: "x".to_owned(),
            is_unique: true,
        };
        let keys = BTreeSet::from([failure]);
        let again = Reading::Red {
            red: &retried,
            keys: &keys,
        };
        // The success of an attempt before the failed one.
        let older = Reading::Green {
            seen: Seen { run: 7, attempt: 1 },
            retried: false,
        };
        for reading in [again, older] {
            let seen = decide(&merged, reading, &fix, &me(B, 1));
            let repair = seen
                .record
                .map_or_else(|| merged.repair.clone(), |next| next.repair);
            assert_eq!(
                (seen.answer, repair),
                (Answer::Claimed, merged.repair.clone())
            );
            let owner = decide(&merged, reading, &fix, &me(A, 1));
            assert_eq!(owner.answer, Answer::Verifying);
        }

        // Seen while its second attempt ran, whose success then proves it.
        let first = decide(&Claim::default(), again, &BTreeSet::new(), &me(A, 0));
        let claim = first.record.expect("claimed");
        let second = Reading::Green {
            seen: Seen { run: 7, attempt: 2 },
            retried: true,
        };
        let ended = decide(&claim, second, &BTreeSet::new(), &me(B, 60));
        assert_eq!(ended.resolved, claim.incidents);
    }

    #[test]
    fn names_are_compared_by_their_whole_length() {
        let failure = |end: &str| {
            Failure::from(&FailureKey {
                job: "j".repeat(200),
                test: format!("{}{end}", "t".repeat(400)),
                is_unique: true,
            })
        };
        let (one, two) = (failure("1"), failure("2"));
        assert_eq!(one.display(), two.display());
        assert!(!one.meets(&two));
    }
}
