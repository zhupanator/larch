//! The one claim on the repair of a red default branch.
//!
//! A repository has one record of it. Whoever changes the record writes it by
//! compare-and-swap, so of two sessions one wins and the other reads again.
//! This module decides what the next record is; it reads and writes nothing.

use super::{ANY_TEST, FailureKey, MAX_FAILURE_KEYS, RedRun};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeSet, fmt::Write as _};

/// How long an owner on another machine may stay silent.
pub const CLAIM_STALE_AFTER_MINUTES: i64 = 60;
const RECORD_VERSION: u32 = 1;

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
    /// Ready, but its owner may not merge.
    Waiting {
        change: Change,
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
    pub run: u64,
    pub first_red: String,
    pub last_green: Option<String>,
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
        let test = if key.test == ANY_TEST {
            ANY_TEST.to_owned()
        } else {
            short_hash(&key.test)
        };
        Self {
            job: short_hash(&key.job),
            test,
            shown: key.display(),
        }
    }
}

impl Failure {
    /// Whether two readings can be of one failure.
    fn meets(&self, other: &Self) -> bool {
        self.job == other.job
            && (self.test == other.test || self.test == ANY_TEST || other.test == ANY_TEST)
    }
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
    /// Read a record, `None` for one that this larch doesn't understand.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        serde_json::from_str::<Self>(text)
            .ok()
            .filter(|claim| claim.version == RECORD_VERSION)
    }

    /// The record's text.
    ///
    /// # Errors
    /// When a value can't be written as JSON.
    pub fn render(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Add what is new in `keys`; whether anything was.
    ///
    /// A new test joins the oldest incident that it meets. Those that meet none
    /// become one new incident. A job that names no test says nothing new of an
    /// incident that it meets.
    fn add(&mut self, red: &RedRun, keys: &BTreeSet<FailureKey>, id: &str) -> bool {
        let mut unmet = Vec::new();
        let mut changed = false;
        for failure in keys.iter().map(Failure::from) {
            let known = |incident: &Incident| incident.failures.contains(&failure);
            if self.incidents.iter().any(known) {
                continue;
            }
            let met = self
                .incidents
                .iter_mut()
                .find(|incident| incident.failures.iter().any(|own| own.meets(&failure)));
            match met {
                Some(incident)
                    if failure.test != ANY_TEST && incident.failures.len() < MAX_FAILURE_KEYS =>
                {
                    incident.failures.push(failure);
                    changed = true;
                }
                Some(_) => {}
                None => unmet.push(failure),
            }
        }
        if unmet.is_empty() {
            return changed;
        }
        self.incidents.push(Incident {
            id: id.to_owned(),
            issue: None,
            failures: unmet,
            run: red.run.database_id,
            first_red: red.first_red.clone(),
            last_green: red.last_green.clone(),
        });
        true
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
/// record and put the outcome into it. `contains_merge` says that the run of
/// `reading` contains the merge commit of a `Verifying` record.
#[must_use]
pub fn decide(claim: &Claim, reading: Reading<'_>, contains_merge: bool, me: &Me<'_>) -> Decision {
    let mut next = claim.clone();
    let mine = claim
        .owner
        .as_ref()
        .is_some_and(|owner| owner.token == me.token);
    let free = claim.owner.as_ref().is_none_or(|owner| {
        me.owner_gone || me.now.saturating_sub(owner.seen) >= CLAIM_STALE_AFTER_MINUTES * 60
    });
    if mine {
        next.owner = Some(me.owner());
    }
    let mut resolved = Vec::new();
    let held = if mine { Answer::Mine } else { Answer::Claimed };
    let answer = match (&claim.repair, reading) {
        // A run without the repair says nothing about it, red or green.
        (Repair::Verifying { .. }, _) if !contains_merge => {
            if mine {
                Answer::Verifying
            } else {
                Answer::Claimed
            }
        }
        (Repair::Verifying { .. }, Reading::Green { .. }) => {
            resolved = std::mem::take(&mut next.incidents);
            next.owner = None;
            next.repair = Repair::Working;
            Answer::Green
        }
        // Only GitHub's answer ends a submission, whoever waits for it.
        (Repair::Submitted { .. }, _) => held,
        (Repair::Waiting { .. }, Reading::Red { .. }) => {
            if !mine && me.may_merge {
                next.give_to(me);
                Answer::Mine
            } else {
                held
            }
        }
        (Repair::Working | Repair::Waiting { .. }, Reading::Green { retried }) => {
            if mine && !retried {
                Answer::Mine
            } else {
                if free || mine {
                    resolved = std::mem::take(&mut next.incidents);
                    next.owner = None;
                    next.repair = Repair::Working;
                }
                Answer::Green
            }
        }
        (Repair::Working | Repair::Verifying { .. }, Reading::Red { red, keys }) => {
            next.repair = Repair::Working;
            next.add(red, keys, me.incident);
            if mine {
                Answer::Mine
            } else if free {
                next.give_to(me);
                Answer::Mine
            } else {
                Answer::Claimed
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
        Answer, Change, Claim, Decision, Failure, Me, Reading, Repair, decide, short_hash,
    };
    use crate::{
        WorkflowRun,
        red_main::{FailureKey, RedRun},
    };
    use std::collections::BTreeSet;

    const GREEN: Reading<'static> = Reading::Green { retried: false };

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

    fn on_red(claim: &Claim, tests: &[&str], contains: bool, me: &Me<'_>) -> Decision {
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
            contains,
            me,
        )
    }

    /// The record after `a` claimed the failure of test `x` at minute 0.
    fn claimed() -> Claim {
        let first = on_red(&Claim::default(), &["x"], false, &me("a", 0));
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
        let loser = on_red(&claim, &["x"], false, &me("b", 0));
        assert_eq!(loser.answer, Answer::Claimed);
        // Looking is no sign of life of the owner.
        assert_eq!(loser.record, None);
        assert_eq!(Claim::parse(&claim.render().expect("JSON")), Some(claim));
        assert_eq!(Claim::parse(r#"{"version":2}"#), None);
    }

    #[test]
    fn a_silent_or_ended_owner_is_followed_and_its_issue_kept() {
        let claim = claimed();
        assert_eq!(
            on_red(&claim, &["x"], false, &me("b", 59)).answer,
            Answer::Claimed
        );
        let gone = Me {
            owner_gone: true,
            ..me("b", 1)
        };
        for next in [me("b", 60), gone] {
            let taken = on_red(&claim, &["x"], false, &next);
            let record = taken.record.expect("taken over");
            assert_eq!((taken.answer, record.generation), (Answer::Mine, 2));
            assert_eq!(record.incidents, claim.incidents);
            // The first owner comes back and is the owner no more.
            let back = Me {
                now: next.now + 60,
                ..me("a", 0)
            };
            assert_eq!(
                on_red(&record, &["x"], false, &back).answer,
                Answer::Claimed
            );
        }
        let renewed = on_red(&claim, &["x"], false, &me("a", 59))
            .record
            .expect("renewed");
        assert_eq!(
            on_red(&renewed, &["x"], false, &me("b", 60)).answer,
            Answer::Claimed
        );
    }

    #[test]
    fn new_failures_join_the_incident_they_meet_or_get_their_own() {
        let more = on_red(&claimed(), &["x", "y"], false, &me("b", 1));
        let two = more.record.expect("a second incident");
        assert_eq!(more.answer, Answer::Claimed);
        assert_eq!(two.owner, claimed().owner, "the same owner, not renewed");
        assert_eq!(two.incidents.len(), 2);
        // A job that names no test meets them and adds nothing.
        assert_eq!(on_red(&two, &["*"], false, &me("b", 1)).record, None);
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
        let early = on_red(&merged, &["x"], false, &me("b", 500));
        assert_eq!((early.answer, early.record), (Answer::Claimed, None));
        assert_eq!(
            on_red(&merged, &["x"], false, &me("a", 1)).answer,
            Answer::Verifying
        );
        let older = decide(&merged, GREEN, false, &me("b", 500));
        assert_eq!((older.record, older.resolved.len()), (None, 0));

        let green = decide(&merged, GREEN, true, &me("b", 1));
        let ended = green.record.expect("ended");
        assert_eq!(
            (green.answer, green.resolved),
            (Answer::Green, merged.incidents.clone())
        );
        assert_eq!((ended.owner, ended.generation), (None, 1));

        let other = on_red(&merged, &["z"], true, &me("a", 1))
            .record
            .expect("red again");
        assert_eq!((other.repair, other.incidents.len()), (Repair::Working, 2));
    }

    #[test]
    fn a_submitted_merge_is_never_repaired_beside() {
        let sent = Claim {
            repair: Repair::Submitted { change: change() },
            ..claimed()
        };
        let late = on_red(&sent, &["x"], false, &me("b", 500));
        assert_eq!((late.answer, late.record), (Answer::Claimed, None));
    }

    #[test]
    fn a_ready_repair_goes_to_whoever_may_merge() {
        let ready = Claim {
            repair: Repair::Waiting { change: change() },
            ..claimed()
        };
        let designer = Me {
            may_merge: false,
            ..me("b", 500)
        };
        assert_eq!(
            on_red(&ready, &["x"], false, &designer).answer,
            Answer::Claimed
        );
        let adopted = on_red(&ready, &["x"], false, &me("b", 1));
        let record = adopted.record.expect("adopted");
        assert_eq!((adopted.answer, record.generation), (Answer::Mine, 2));
        assert_eq!(
            record.repair, ready.repair,
            "the change keeps its own generation"
        );
    }

    #[test]
    fn green_by_another_change_ends_only_an_abandoned_claim() {
        let claim = claimed();
        let alive = decide(&claim, GREEN, false, &me("b", 1));
        assert_eq!((alive.answer, alive.record), (Answer::Green, None));
        // It may be a flaky test, so its owner goes on.
        assert_eq!(
            decide(&claim, GREEN, false, &me("a", 1)).answer,
            Answer::Mine
        );
        let ended = decide(&claim, GREEN, false, &me("b", 60));
        assert_eq!(ended.resolved, claim.incidents);
        let retried = decide(&claim, Reading::Green { retried: true }, false, &me("a", 1));
        assert_eq!(
            (retried.answer, retried.resolved),
            (Answer::Green, claim.incidents)
        );
        let nothing = decide(&Claim::default(), GREEN, false, &me("b", 0));
        assert_eq!((nothing.answer, nothing.record), (Answer::Green, None));
    }

    #[test]
    fn names_are_compared_by_their_whole_length() {
        let long = "t".repeat(400);
        assert_ne!(short_hash(&long), short_hash(&format!("{long}2")));
    }
}
