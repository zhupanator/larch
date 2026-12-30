//! The one claim on the repair of a red default branch.
//!
//! A repository has one record of it. Whoever changes the record writes it by
//! compare-and-swap, so of two sessions one wins and the other reads again.
//! This module decides what the next record is; it reads and writes nothing.

use super::{ANY, FailureKey, MAX_FAILURE_KEYS, RedRun, shown};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeSet, fmt::Write as _};

/// How long an owner on another machine may stay silent.
pub const CLAIM_STALE_AFTER_MINUTES: u64 = 60;
const RECORD_VERSION: u32 = 1;
/// With [`MAX_FAILURE_KEYS`] this bounds the record.
const MAX_INCIDENTS: usize = 20;

/// The record. Without an owner nobody repairs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    version: u32,
    /// Counts the owners. It never goes back, so an old owner is known.
    pub generation: u64,
    pub owner: Option<Owner>,
    pub repair: Repair,
    /// The failures whose issues are open.
    pub incidents: Vec<Incident>,
}

impl Default for Claim {
    fn default() -> Self {
        Self {
            version: RECORD_VERSION,
            generation: 0,
            owner: None,
            repair: Repair::Working,
            incidents: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    /// The hash of a token that only the owner's machine has.
    pub token: String,
    pub skill: String,
    /// The owner's last call, in seconds since 1970.
    pub seen: i64,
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
    /// The owner that made its branch.
    pub generation: u64,
}

/// One failure with an issue of its own.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Incident {
    /// Never changes, whoever owns the repair. The issue's marker holds it.
    pub id: String,
    pub issue: Option<u64>,
    pub failures: Vec<Failure>,
    /// The newest red run with it. An older run proves nothing about it.
    pub run: u64,
    pub first_red: String,
    pub last_green: Option<String>,
    /// Its repair, once merged. Only a run that contains it proves it.
    pub merge_commit: Option<String>,
}

/// A [`FailureKey`] in the record: hashes to compare, and a name to show.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    job: String,
    test: String,
    pub shown: String,
}

impl From<&FailureKey> for Failure {
    fn from(key: &FailureKey) -> Self {
        let compared = |name: &str| {
            if name == ANY {
                ANY.to_owned()
            } else {
                short_hash(name)
            }
        };
        Self {
            job: compared(&key.job),
            test: compared(&key.test),
            shown: key.display(),
        }
    }
}

impl Failure {
    /// Whether two readings can be of one failure.
    fn meets(&self, other: &Self) -> bool {
        let same = |one: &str, two: &str| one == two || one == ANY || two == ANY;
        same(&self.job, &other.job) && same(&self.test, &other.test)
    }
}

impl Incident {
    fn meets(&self, failure: &Failure) -> bool {
        self.failures.iter().any(|own| own.meets(failure))
    }

    /// Add `more`. An incident with too many failures stands for all.
    fn join(&mut self, more: impl IntoIterator<Item = Failure>) {
        self.failures.extend(more);
        if self.failures.len() > MAX_FAILURE_KEYS {
            self.failures = vec![Failure::from(&FailureKey::any())];
        }
    }

    fn has_sound_words(&self) -> bool {
        let words = [Some(&self.id), Some(&self.first_red)];
        let commits = [self.last_green.as_ref(), self.merge_commit.as_ref()];
        words
            .into_iter()
            .chain(commits)
            .flatten()
            .all(|text| word(text))
            && self.failures.len() <= MAX_FAILURE_KEYS
            && self
                .failures
                .iter()
                .flat_map(|failure| [&failure.job, &failure.test])
                .all(|name| name == ANY || word(name))
    }
}

/// Whether `text` can be a hash, a commit, an id or a skill.
fn word(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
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
        for incident in &mut claim.incidents {
            for failure in &mut incident.failures {
                failure.shown = shown(&failure.shown);
            }
        }
        Some(claim)
    }

    fn is_sound(&self) -> bool {
        let owner = self
            .owner
            .as_ref()
            .is_none_or(|owner| word(&owner.token) && word(&owner.skill));
        let repair = match &self.repair {
            Repair::Working => true,
            Repair::Waiting { change, .. } | Repair::Submitted { change } => word(&change.head),
            Repair::Verifying { merge_commit } => word(merge_commit),
        };
        self.version == RECORD_VERSION
            && u32::try_from(self.generation).is_ok()
            && owner
            && repair
            && self.incidents.len() <= MAX_INCIDENTS
            && self.incidents.iter().all(Incident::has_sound_words)
    }

    /// The commits whose presence in the run of a reading [`decide`] asks for.
    #[must_use]
    pub fn merge_commits(&self) -> BTreeSet<&str> {
        let verifying = match &self.repair {
            Repair::Verifying { merge_commit } => Some(merge_commit),
            _ => None,
        };
        let earlier = self
            .incidents
            .iter()
            .filter_map(|one| one.merge_commit.as_ref());
        earlier.chain(verifying).map(String::as_str).collect()
    }

    /// The record's text.
    ///
    /// # Errors
    /// When a value can't be written as JSON.
    pub fn render(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Add what is new in `keys`.
    ///
    /// A new test joins the oldest incident that it meets. Those that meet none
    /// become one new incident. A job that names no test says nothing new of an
    /// incident that it meets.
    fn add(&mut self, red: &RedRun, keys: &BTreeSet<FailureKey>, id: &str) {
        let run = red.run.database_id;
        let mut unmet = Vec::new();
        for failure in keys.iter().map(Failure::from) {
            let known = |incident: &Incident| incident.failures.contains(&failure);
            let is_new = failure.test != ANY && !self.incidents.iter().any(known);
            let mut met = self
                .incidents
                .iter_mut()
                .filter(|incident| incident.meets(&failure))
                .peekable();
            if met.peek().is_none() {
                unmet.push(failure);
                continue;
            }
            let mut joins = is_new.then(|| failure.clone());
            for incident in met {
                incident.run = incident.run.max(run);
                incident.join(joins.take());
            }
        }
        if unmet.is_empty() {
            return;
        }
        if self.incidents.len() >= MAX_INCIDENTS
            && let Some(last) = self.incidents.last_mut()
        {
            last.run = last.run.max(run);
            last.join(unmet);
            return;
        }
        self.incidents.push(Incident {
            id: id.to_owned(),
            issue: None,
            failures: unmet,
            run,
            first_red: red.first_red.clone(),
            last_green: red.last_green.clone(),
            merge_commit: None,
        });
    }

    fn give_to(&mut self, me: &Me<'_>) {
        self.generation += 1;
        self.owner = Some(me.owner());
    }
}

/// The session that asks.
#[derive(Clone, Copy, Debug)]
pub struct Me<'a> {
    /// The hash of the token it has, or gets if it wins.
    pub token: &'a str,
    pub skill: &'a str,
    pub may_merge: bool,
    /// This machine proves that the owner's process has ended.
    pub owner_gone: bool,
    /// For a new incident.
    pub incident: &'a str,
    /// In seconds since 1970.
    pub now: i64,
}

impl Me<'_> {
    fn owner(&self) -> Owner {
        Owner {
            token: self.token.to_owned(),
            skill: self.skill.to_owned(),
            seen: self.now,
        }
    }
}

/// What main's newest run with a result says.
#[derive(Clone, Copy, Debug)]
pub enum Reading<'a> {
    Green {
        run: u64,
        /// The failed run itself succeeded when GitHub's own failure was run
        /// again, so nothing is left to repair.
        retried: bool,
    },
    Red {
        red: &'a RedRun,
        keys: &'a BTreeSet<FailureKey>,
    },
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
    /// Incidents whose issues are closed after the record is written.
    pub resolved: Vec<Incident>,
}

/// Decide what the session does.
///
/// The caller has asked GitHub about the change of a `Waiting` or `Submitted`
/// record and put the outcome into it. `contained` holds those of
/// [`Claim::merge_commits`] that the run of `reading` contains.
#[must_use]
pub fn decide(
    claim: &Claim,
    reading: Reading<'_>,
    contained: &BTreeSet<&str>,
    me: &Me<'_>,
) -> Decision {
    let mut next = claim.clone();
    let mine = claim
        .owner
        .as_ref()
        .is_some_and(|owner| owner.token == me.token);
    // A time far in the future is as wrong as one long ago.
    let free = claim.owner.as_ref().is_none_or(|owner| {
        me.owner_gone || me.now.abs_diff(owner.seen) >= CLAIM_STALE_AFTER_MINUTES * 60
    });
    if mine {
        next.owner = Some(me.owner());
    }
    // A run without the repair says nothing about it, red or green.
    let merged = match &claim.repair {
        Repair::Verifying { merge_commit } => Some(contained.contains(merge_commit.as_str())),
        _ => None,
    };
    if let Repair::Verifying { merge_commit } = &claim.repair
        && merged == Some(true)
    {
        for incident in &mut next.incidents {
            incident.merge_commit = Some(merge_commit.clone());
        }
        next.repair = Repair::Working;
        // A further repair gets a branch of its own.
        next.generation += 1;
    }
    if let Reading::Red { red, keys } = reading {
        next.add(red, keys, me.incident);
    }
    let mut resolved = Vec::new();
    let held = if mine { Answer::Mine } else { Answer::Claimed };
    let answer = match (&mut next.repair, reading) {
        (Repair::Verifying { .. }, _) if mine => Answer::Verifying,
        // Only GitHub's answer ends a submission, whoever waits for it.
        (Repair::Verifying { .. } | Repair::Submitted { .. }, _) => held,
        (Repair::Waiting { taken, .. }, Reading::Red { .. }) => {
            if me.may_merge && (mine || free || !*taken) {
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
            if !mine && free {
                next.give_to(me);
                Answer::Mine
            } else {
                held
            }
        }
        (Repair::Working | Repair::Waiting { .. }, Reading::Green { run, retried }) => {
            if claim.incidents.iter().any(|incident| run < incident.run) {
                held
            } else if merged.is_none() && mine && !retried {
                // It may be a flaky test, so its owner goes on.
                Answer::Mine
            } else {
                if merged.is_some() || mine || free {
                    let proven = |incident: &mut Incident| {
                        let commit = incident.merge_commit.as_deref();
                        commit.is_none_or(|commit| contained.contains(commit))
                    };
                    resolved = next.incidents.extract_if(.., proven).collect();
                    next.owner = None;
                    next.repair = Repair::Working;
                }
                Answer::Green
            }
        }
    };
    Decision {
        answer,
        record: (next != *claim).then_some(next),
        resolved,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Answer, Change, Claim, Decision, Failure, Incident, Me, Reading, Repair, decide, short_hash,
    };
    use crate::{
        WorkflowRun,
        red_main::{FailureKey, RedRun},
    };
    use std::collections::BTreeSet;

    const GREEN: Reading<'static> = Reading::Green {
        run: 8,
        retried: false,
    };

    fn me(token: &'static str, minutes: i64) -> Me<'static> {
        Me {
            token,
            skill: "implement",
            may_merge: true,
            owner_gone: false,
            incident: "new",
            now: minutes * 60,
        }
    }

    fn red() -> RedRun {
        RedRun {
            run: WorkflowRun {
                database_id: 7,
                status: "completed".to_owned(),
                conclusion: Some("failure".to_owned()),
                head_sha: "bad".to_owned(),
                event: "push".to_owned(),
                workflow_name: "CI".to_owned(),
                attempt: 1,
            },
            first_red: "bad".to_owned(),
            last_green: Some("good".to_owned()),
        }
    }

    fn on_red(claim: &Claim, tests: &[&str], contains: &[&str], me: &Me<'_>) -> Decision {
        let keys: BTreeSet<_> = tests
            .iter()
            .map(|test| FailureKey {
                job: "tests".to_owned(),
                test: (*test).to_owned(),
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
        let first = on_red(&Claim::default(), &["x"], &[], &me("a", 0));
        assert_eq!(first.answer, Answer::Mine);
        first.record.expect("a claim is written")
    }

    fn change() -> Change {
        Change {
            number: 9,
            head: "head".to_owned(),
            generation: 1,
        }
    }

    #[test]
    fn failures_meet_by_test_or_by_a_job_that_names_none() {
        let failure = |job: &str, test: &str| {
            Failure::from(&FailureKey {
                job: job.to_owned(),
                test: test.to_owned(),
            })
        };
        let one = failure("a", "x");
        let whole = failure("a", "*");
        assert!(one.meets(&one) && one.meets(&whole) && whole.meets(&one));
        assert!(!one.meets(&failure("a", "y")) && !whole.meets(&failure("b", "*")));
    }

    #[test]
    fn the_loser_of_a_race_reads_the_winners_claim() {
        let claim = claimed();
        assert_eq!((claim.generation, claim.incidents.len()), (1, 1));
        let loser = on_red(&claim, &["x"], &[], &me("b", 0));
        assert_eq!(loser.answer, Answer::Claimed);
        // Looking is no sign of life of the owner.
        assert_eq!(loser.record, None);
        assert_eq!(Claim::parse(&claim.render().expect("JSON")), Some(claim));
    }

    #[test]
    fn a_silent_or_ended_owner_is_followed_and_its_issue_kept() {
        let claim = claimed();
        assert_eq!(
            on_red(&claim, &["x"], &[], &me("b", 59)).answer,
            Answer::Claimed
        );
        let gone = Me {
            owner_gone: true,
            ..me("b", 1)
        };
        for next in [me("b", 60), gone] {
            let taken = on_red(&claim, &["x"], &[], &next);
            let record = taken.record.expect("taken over");
            assert_eq!((taken.answer, record.generation), (Answer::Mine, 2));
            assert_eq!(record.incidents, claim.incidents);
            // The first owner comes back and is the owner no more.
            let back = Me {
                now: next.now + 60,
                ..me("a", 0)
            };
            assert_eq!(on_red(&record, &["x"], &[], &back).answer, Answer::Claimed);
        }
        let renewed = on_red(&claim, &["x"], &[], &me("a", 59))
            .record
            .expect("renewed");
        assert_eq!(
            on_red(&renewed, &["x"], &[], &me("b", 60)).answer,
            Answer::Claimed
        );
    }

    #[test]
    fn new_failures_join_the_incident_they_meet_or_get_their_own() {
        let more = on_red(&claimed(), &["x", "y"], &[], &me("b", 1));
        let two = more.record.expect("a second incident");
        assert_eq!(more.answer, Answer::Claimed);
        assert_eq!(two.owner, claimed().owner, "the same owner, not renewed");
        assert_eq!(two.incidents.len(), 2);
        // A job that names no test meets them and adds nothing.
        assert_eq!(on_red(&two, &["*"], &[], &me("b", 1)).record, None);
    }

    #[test]
    fn only_a_run_with_the_repair_verifies_it() {
        let merged = Claim {
            repair: Repair::Verifying {
                merge_commit: "fix".to_owned(),
            },
            ..claimed()
        };
        // Older results change nothing, and nobody starts again.
        let early = on_red(&merged, &["x"], &[], &me("b", 500));
        assert_eq!((early.answer, early.record), (Answer::Claimed, None));
        assert_eq!(
            on_red(&merged, &["x"], &[], &me("a", 1)).answer,
            Answer::Verifying
        );
        let older = decide(&merged, GREEN, &BTreeSet::new(), &me("b", 500));
        assert_eq!((older.record, older.resolved.len()), (None, 0));

        let green = decide(&merged, GREEN, &BTreeSet::from(["fix"]), &me("b", 1));
        let ended = green.record.expect("ended");
        let repaired = Incident {
            merge_commit: Some("fix".to_owned()),
            ..merged.incidents[0].clone()
        };
        assert_eq!(
            (green.answer, green.resolved),
            (Answer::Green, vec![repaired])
        );
        assert_eq!((ended.owner, ended.generation), (None, 2));

        let other = on_red(&merged, &["z"], &["fix"], &me("a", 1))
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
        // A later run without that merge proves only the other failure.
        let gone = me("b", 500);
        let elsewhere = decide(&other, GREEN, &BTreeSet::new(), &gone);
        assert_eq!(elsewhere.resolved, other.incidents[1..]);
        assert_eq!(other.merge_commits(), BTreeSet::from(["fix"]));
        let whole = decide(&other, GREEN, &other.merge_commits(), &gone);
        assert_eq!(whole.resolved, other.incidents);
    }

    #[test]
    fn a_run_older_than_the_failure_proves_nothing() {
        let old = Reading::Green {
            run: 6,
            retried: false,
        };
        let late = decide(&claimed(), old, &BTreeSet::new(), &me("b", 500));
        assert_eq!((late.answer, late.record), (Answer::Claimed, None));
        assert_eq!(late.resolved, []);
    }

    #[test]
    fn a_record_that_larch_would_not_write_is_refused_or_cleaned() {
        let sound = claimed().render().expect("JSON");
        for (from, to) in [
            (r#""version":1"#, r#""version":2"#),
            (r#""generation":1"#, r#""generation":18446744073709551615"#),
            (r#""first_red":"bad""#, r#""first_red":"a b""#),
        ] {
            assert!(sound.contains(from), "{sound}");
            assert_eq!(Claim::parse(&sound.replace(from, to)), None, "{to}");
        }
        let secret = format!("ghp_{}", "a".repeat(36));
        let text = sound.replace("tests: x", &format!("a\\n{secret}{}", "y".repeat(400)));
        let read = Claim::parse(&text).expect("cleaned");
        let name = &read.incidents[0].failures[0].shown;
        assert!(!name.contains(&secret) && !name.contains('\n'), "{name}");
        assert!(name.chars().count() <= 160, "{name}");

        // Nobody owns the repair for ever by a wrong clock.
        let ahead = sound.replace(r#""seen":0"#, &format!(r#""seen":{}"#, i64::MAX));
        let ahead = Claim::parse(&ahead).expect("read");
        assert_ne!(ahead, claimed());
        assert_eq!(
            on_red(&ahead, &["x"], &[], &me("b", 1)).answer,
            Answer::Mine
        );
    }

    #[test]
    fn the_record_stays_bounded_and_loses_no_failure() {
        let mut claim = claimed();
        for id in 0..40 {
            let test = format!("t{id}");
            if let Some(next) = on_red(&claim, &[&test], &[], &me("b", 1)).record {
                claim = next;
            }
        }
        assert_eq!(claim.incidents.len(), 20);
        assert_eq!(
            Claim::parse(&claim.render().expect("JSON")).as_ref(),
            Some(&claim)
        );
        let many: Vec<_> = (100..160).map(|id| format!("t{id}")).collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        let claim = on_red(&claim, &many, &[], &me("b", 1))
            .record
            .expect("added");
        let last = claim.incidents.last().expect("one");
        assert_eq!(last.failures.len(), 1);
        assert_eq!(last.failures[0].shown, "more failures than are listed");
    }

    #[test]
    fn a_submitted_merge_is_never_repaired_beside() {
        let sent = Claim {
            repair: Repair::Submitted { change: change() },
            ..claimed()
        };
        let late = on_red(&sent, &["x"], &[], &me("b", 500));
        assert_eq!((late.answer, late.record), (Answer::Claimed, None));
        // Another failure is kept for the owner.
        let other = on_red(&sent, &["z"], &[], &me("b", 1))
            .record
            .expect("kept");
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
            ..me("b", 500)
        };
        assert_eq!(
            on_red(&ready, &["x"], &[], &designer).answer,
            Answer::Claimed
        );
        let adopted = on_red(&ready, &["x"], &[], &me("b", 1));
        let record = adopted.record.expect("adopted");
        assert_eq!((adopted.answer, record.generation), (Answer::Mine, 2));
        let taken = Repair::Waiting {
            change: change(),
            taken: true,
        };
        assert_eq!(record.repair, taken, "the change keeps its own generation");
        // Nobody takes it from an owner who reviews it.
        let third = on_red(&record, &["x"], &[], &me("c", 2));
        assert_eq!((third.answer, third.record), (Answer::Claimed, None));
        assert_eq!(
            on_red(&record, &["x"], &[], &me("c", 61)).answer,
            Answer::Mine
        );
    }

    #[test]
    fn green_by_another_change_ends_only_an_abandoned_claim() {
        let claim = claimed();
        let alive = decide(&claim, GREEN, &BTreeSet::new(), &me("b", 1));
        assert_eq!((alive.answer, alive.record), (Answer::Green, None));
        // It may be a flaky test, so its owner goes on.
        assert_eq!(
            decide(&claim, GREEN, &BTreeSet::new(), &me("a", 1)).answer,
            Answer::Mine
        );
        let ended = decide(&claim, GREEN, &BTreeSet::new(), &me("b", 60));
        assert_eq!(ended.resolved, claim.incidents);
        let retried = decide(
            &claim,
            Reading::Green {
                run: 7,
                retried: true,
            },
            &BTreeSet::new(),
            &me("a", 1),
        );
        assert_eq!(
            (retried.answer, retried.resolved),
            (Answer::Green, claim.incidents)
        );
        let nothing = decide(&Claim::default(), GREEN, &BTreeSet::new(), &me("b", 0));
        assert_eq!((nothing.answer, nothing.record), (Answer::Green, None));
    }

    #[test]
    fn names_are_compared_by_their_whole_length() {
        let long = "t".repeat(400);
        assert_ne!(short_hash(&long), short_hash(&format!("{long}2")));
    }
}
