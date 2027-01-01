//! A completed implementation that goes on without its owner (#9828).
//!
//! An owner whose context is large hands back `more` with `next: first review`
//! after it recorded a [`Transfer`]: what it pushed, and the engineering
//! evidence a later agreement or owner needs. The session's `advance` then
//! takes the step through its pipeline and first review as one outstanding
//! operation, an [`Advance`], and ends in an ordinary hand-back. Neither record
//! passes a gate: `record` checks that hand-back as it does an owner's.

use super::{
    handback::remainder::{LEFT, NOTHING},
    lift::{NOTE_SEPARATOR, note_parts},
    timeline::is_full_sha,
};
use serde::{Deserialize, Serialize};

/// The owner's record of a completed push, in the step's directory.
pub const TRANSFER_FILE: &str = "transfer.json";
/// The operation's record, in the step's directory.
pub const ADVANCE_FILE: &str = "advance.json";

const VERSION: u32 = 1;

/// The headings of the engineering evidence, each once and in this order. Each
/// has text, `none` where there is nothing to say.
pub const HEADINGS: [&str; 7] = [
    "intended",
    "decisions",
    "rejected",
    "weak spots",
    "unchecked",
    "evidence",
    "left",
];

/// What an owner completed, bound to who recorded it and to what it pushed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    version: u32,
    /// The run directory's name.
    pub run: String,
    pub step: String,
    /// The owner's description, `<step> own` or `<step> own <k>`.
    pub owner: String,
    /// The PRs in order, each with its head and target branch.
    pub prs: Vec<String>,
    pub heads: Vec<String>,
    pub targets: Vec<String>,
    /// The reviewers a rule of the run adds.
    pub add: Vec<String>,
    /// The [`words`](super::note_entries::words) of the step's note in the state
    /// table, which carries the operator's rules of the step, as they were at the
    /// push.
    pub note: String,
    /// The evidence, as [`evidence`] checked it.
    pub evidence: String,
    /// Those of `prs` that are merged already: nothing of them goes on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<String>,
}

impl Transfer {
    /// A transfer of `prs`, each a reference, a head and a target branch, made
    /// while the words of the step's note were `note`.
    ///
    /// # Errors
    /// Names what of it is missing or out of form.
    pub fn new(
        (run, step, owner): (&str, &str, &str),
        prs: Vec<(String, String, String)>,
        add: Vec<String>,
        note: &str,
        text: &str,
    ) -> Result<Self, String> {
        evidence(text)?;
        let mut made = Self {
            version: VERSION,
            run: run.to_owned(),
            step: step.to_owned(),
            owner: owner.to_owned(),
            prs: Vec::new(),
            heads: Vec::new(),
            targets: Vec::new(),
            add,
            note: note.to_owned(),
            evidence: text.to_owned(),
            merged: Vec::new(),
        };
        for (pr, head, target) in prs {
            made.prs.push(pr);
            made.heads.push(head);
            made.targets.push(target);
        }
        made.check()?;
        Ok(made)
    }

    fn check(&self) -> Result<(), String> {
        if self.version != VERSION {
            return Err(format!("version {} is not {VERSION}", self.version));
        }
        if self.prs.is_empty() {
            return Err("it names no PR".to_owned());
        }
        if self.heads.len() != self.prs.len() || self.targets.len() != self.prs.len() {
            return Err("it has not one head and one target for each PR".to_owned());
        }
        if let Some(head) = self.heads.iter().find(|head| !is_full_sha(head)) {
            return Err(format!("its head `{head}` is not 40 hex digits"));
        }
        evidence(&self.evidence).map(|_| ())
    }

    /// # Errors
    /// Names what is out of form.
    pub fn parse(text: &str) -> Result<Self, String> {
        let read: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        read.check()?;
        Ok(read)
    }

    /// Whether this is the push of `owner` that the state has as `prs` at
    /// `heads`. Any other is an earlier one's, and moves nothing.
    #[must_use]
    pub fn is_of(&self, step: &str, owner: &str, prs: &[String], heads: &[String]) -> bool {
        let mut each = self.prs.iter().zip(self.heads.iter().zip(heads));
        self.step == step
            && self.owner == owner
            && self.prs == prs
            && self.heads.len() == heads.len()
            && each.all(|(pr, (own, head))| own == head || self.merged.contains(pr))
    }

    /// The PRs that are to land yet, each with its head and target branch.
    pub fn open(&self) -> impl Iterator<Item = (&String, &String, &String)> {
        let each = self.prs.iter().zip(self.heads.iter().zip(&self.targets));
        each.filter(|(pr, _)| !self.merged.contains(pr))
            .map(|(pr, (head, target))| (pr, head, target))
    }

    /// What is new and what is gone in the words of the step's note, `now`, since
    /// the push. `None` while they are the same.
    #[must_use]
    pub fn changed(&self, now: &str) -> Option<String> {
        let parts = |note| -> Vec<&str> { note_parts(note).filter(|it| !it.is_empty()).collect() };
        let (mut had, mut now) = (parts(&self.note), parts(now));
        if had == now {
            return None;
        }
        let same = |(one, other): &(&&str, &&str)| one == other;
        let before = had.iter().zip(&now).take_while(same).count();
        had.drain(..before);
        now.drain(..before);
        let after = had.iter().rev().zip(now.iter().rev());
        let after = after.take_while(same).count();
        had.truncate(had.len() - after);
        now.truncate(now.len() - after);
        let told = [("new", now), ("gone", had)].map(|(word, parts)| {
            (!parts.is_empty()).then(|| format!("{word}: {}", parts.join(NOTE_SEPARATOR)))
        });
        Some(
            told.into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(NOTE_SEPARATOR),
        )
    }

    /// What of the Done-when the PRs leave undone, on one line: the `left` of
    /// an agreement under protocol 2, whose `more` can't carry one.
    #[must_use]
    pub fn left(&self) -> String {
        let left = evidence(&self.evidence).ok().and_then(|mut had| had.pop());
        left.map_or_else(|| NOTHING.to_owned(), |text| super::table::one_line(&text))
    }
}

/// The texts of `text` under [`HEADINGS`], in order.
///
/// # Errors
/// A heading missing, twice, out of order or with nothing under it.
pub fn evidence(text: &str) -> Result<Vec<String>, String> {
    let mut found: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            found.push((heading.trim(), Vec::new()));
        } else if let Some((_, lines)) = found.last_mut() {
            lines.push(line);
        } else if !line.trim().is_empty() {
            return Err("text stands before the first heading".to_owned());
        }
    }
    let had: Vec<&str> = found.iter().map(|(heading, _)| *heading).collect();
    if had != HEADINGS {
        return Err(format!(
            "want the headings `## {}`, each once and in this order",
            HEADINGS.join("`, `## ")
        ));
    }
    found
        .into_iter()
        .map(|(heading, lines)| {
            let text = lines.join("\n").trim().to_owned();
            if text.is_empty() {
                return Err(format!("nothing stands under `## {heading}`: write `none`"));
            }
            Ok(text)
        })
        .collect()
}

/// How far an operation is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Pipeline,
    Review,
}

/// What an operation came to: the hand-back it wrote, whole, so that a cut
/// between this record and the file loses nothing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct End {
    pub handback: String,
    /// The digest of that text, as `record` keeps it.
    pub digest: String,
}

/// The one outstanding operation of a step, kept before its work starts.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Advance {
    version: u32,
    /// Unique to the operation; one gone on with keeps it.
    pub id: String,
    /// The job that ran it last, `-` for none.
    pub job: String,
    pub transfer: Transfer,
    pub phase: Phase,
    /// The round a red or a conflict took, so that it is taken once.
    pub round: Option<u32>,
    /// The `slow` lines of the PRs' green CI waits, for the reviewers.
    pub slow: Vec<String>,
    pub end: Option<End>,
}

impl Advance {
    #[must_use]
    pub const fn new(id: String, job: String, transfer: Transfer) -> Self {
        Self {
            version: VERSION,
            id,
            job,
            transfer,
            phase: Phase::Pipeline,
            round: None,
            slow: Vec::new(),
            end: None,
        }
    }

    /// # Errors
    /// Names what is out of form.
    pub fn parse(text: &str) -> Result<Self, String> {
        let read = of_version(text, |read: &Self| read.version, VERSION)?;
        read.transfer.check()?;
        Ok(read)
    }
}

/// The JSON record `text`, whose form must be of the version `want`.
///
/// # Errors
/// Says what of it is damaged, or names the version it has.
pub(super) fn of_version<T: serde::de::DeserializeOwned>(
    text: &str,
    version: impl Fn(&T) -> u32,
    want: u32,
) -> Result<T, String> {
    let read: T = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let found = version(&read);
    if found == want {
        Ok(read)
    } else {
        Err(format!("version {found} is not {want}"))
    }
}

/// Where a step's operation stands, for the scheduler and the watch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    /// A recorded transfer, or an operation cut off: `advance` goes on.
    Due,
    /// A live process has it.
    Live,
    /// It ended, and its hand-back is not recorded.
    Unrecorded,
}

/// What is known of an ended operation's hand-back.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filed {
    /// The operation ended and the file isn't there.
    Missing,
    There,
    Recorded,
    /// `record` read it and refused it: its owner's successor goes on.
    Refused,
}

/// Where a step's operation stands.
///
/// `transfer` is the newest owner's when its `more` hand-back is recorded,
/// `kept` the step's last operation, `live` whether a live process holds the
/// step, and `filed` what became of `kept`'s hand-back.
#[must_use]
pub fn standing(
    transfer: Option<&Transfer>,
    kept: Option<&Advance>,
    live: bool,
    filed: Filed,
) -> Option<Standing> {
    let kept = kept.filter(|kept| transfer.is_none_or(|new| *new == kept.transfer));
    match kept {
        _ if live && (kept.is_some() || transfer.is_some()) => Some(Standing::Live),
        Some(Advance { end: Some(_), .. }) => match filed {
            Filed::Recorded | Filed::Refused => None,
            Filed::There => Some(Standing::Unrecorded),
            Filed::Missing => Some(Standing::Due),
        },
        // One cut off whose transfer is no longer the step's is an earlier
        // owner's: a later push or owner took its place.
        _ => transfer.map(|_| Standing::Due),
    }
}

/// What an operation came to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ending {
    /// The review is clean: its `handback <key>: <value>` lines.
    Agreed(Vec<String>),
    /// An owner goes on, at this `next:`.
    More(String),
    /// An escalation's kind and text.
    Escalate(String),
}

/// The hand-back of `ending`, in the fixed grammar, for the step of
/// `transfer`, of which `rounds` review rounds ran. An agreement leaves `rest`
/// of the issue undone.
///
/// # Errors
/// A text that the grammar refuses.
pub fn handback(
    transfer: &Transfer,
    ending: &Ending,
    rounds: usize,
    rest: Option<&str>,
) -> Result<String, String> {
    let given = |key: &str, other: &str| {
        let prefix = format!("handback {key}: ");
        let lines = if let Ending::Agreed(lines) = ending {
            lines.as_slice()
        } else {
            &[]
        };
        let found = lines.iter().find_map(|line| line.strip_prefix(&prefix));
        found.unwrap_or(other).to_owned()
    };
    let none = || "none".to_owned();
    let dash = || "-".to_owned();
    let (verdict, next, escalate, left) = match ending {
        Ending::Agreed(_) => ("agreed", dash(), none(), rest.unwrap_or(NOTHING).to_owned()),
        Ending::More(next) => (
            "more",
            super::table::one_line(next),
            none(),
            NOTHING.to_owned(),
        ),
        Ending::Escalate(what) => (
            "escalate",
            dash(),
            super::table::one_line(what),
            NOTHING.to_owned(),
        ),
    };
    let heads: Vec<&str> = (transfer.prs.iter().zip(&transfer.heads))
        .map(|(pr, head)| {
            if transfer.merged.contains(pr) {
                "-"
            } else {
                head
            }
        })
        .collect();
    let rows = [
        ("step", transfer.step.clone()),
        ("verdict", verdict.to_owned()),
        ("mr", transfer.prs.join(", ")),
        ("head", heads.join(", ")),
        ("merged", dash()),
        ("landing", dash()),
        ("approvals", none()),
        ("done_by", dash()),
        ("red_after", "0".to_owned()),
        ("risk", dash()),
        ("reviewers", given("reviewers", "-")),
        ("contested", given("contested", "0")),
        ("settled", given("settled", "-")),
        ("rounds", given("rounds", &rounds.to_string())),
        ("blocking", given("blocking", "-")),
        ("other", given("other", "-")),
        ("capped", given("capped", "0")),
        ("decided_alone", given("decided_alone", "0")),
        ("escalate", escalate),
        ("found", none()),
        ("next", next),
        (LEFT, left),
    ];
    let text = rows
        .map(|(key, value)| format!("{key}: {value}\n"))
        .concat();
    super::handback::v2::parse_owner_v2(&text, &transfer.step)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVIDENCE: &str = "## intended\na\n## decisions\nb\n## rejected\nnone\n## weak spots\nnone\n## unchecked\nnone\n## evidence\nc\n## left\nthe docs,\nof part 2\n";

    fn transfer(head: &str) -> Transfer {
        let pr = (
            "acme/widgets#7".to_owned(),
            head.repeat(40),
            "main".to_owned(),
        );
        Transfer::new(
            ("run", "s1", "s1 own"),
            vec![pr],
            Vec::new(),
            "a rule",
            EVIDENCE,
        )
        .expect("transfer")
    }

    #[test]
    fn the_evidence_has_every_heading_with_text() {
        assert_eq!(transfer("a").left(), "the docs, of part 2");
        for (broken, why) in [
            (EVIDENCE.replace("## rejected\nnone\n", ""), "want the"),
            (
                EVIDENCE.replace("## rejected\nnone", "## rejected"),
                "nothing stands",
            ),
            (format!("x\n{EVIDENCE}"), "before the first"),
            (format!("{EVIDENCE}## left\nx\n"), "want the"),
        ] {
            let said = evidence(&broken).expect_err("refused");
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn a_transfer_is_of_one_owner_and_one_push() {
        let made = transfer("a");
        let text = serde_json::to_string(&made).expect("text");
        assert_eq!(Transfer::parse(&text), Ok(made.clone()));
        assert!(Transfer::parse(&text.replace(&"a".repeat(40), "a1")).is_err());
        assert!(Transfer::parse(&text.replace("\"version\":1", "\"version\":2")).is_err());
        assert!(made.is_of("s1", "s1 own", &made.prs, &made.heads));
        assert!(!made.is_of("s1", "s1 own 2", &made.prs, &made.heads));
        assert!(!made.is_of("s1", "s1 own", &made.prs, &["b".repeat(40)]));
        let mut landed = made.clone();
        landed.merged.clone_from(&landed.prs);
        assert!(landed.is_of("s1", "s1 own", &made.prs, &["-".to_owned()]));
        assert_eq!((landed.open().count(), made.open().count()), (0, 1));
    }

    #[test]
    fn a_changed_note_names_what_is_new_and_what_is_gone() {
        let made = transfer("a");
        assert_eq!(made.changed("a rule"), None);
        for (now, told) in [
            ("a rule ; another", "new: another"),
            ("first; a rule", "new: first"),
            ("", "gone: a rule"),
            ("its rule", "new: its rule ; gone: a rule"),
        ] {
            assert_eq!(made.changed(now).as_deref(), Some(told));
        }
        let more = Transfer {
            note: "a; b; c; d".to_owned(),
            ..made
        };
        assert_eq!(more.changed("a ; b ; c ; d"), None);
        assert_eq!(
            more.changed("a; c; b; d").as_deref(),
            Some("new: c ; b ; gone: b ; c")
        );
        assert_eq!(more.changed("a; b; b; c; d").as_deref(), Some("new: b"));
    }

    #[test]
    fn an_operation_holds_its_step_until_its_hand_back_is_recorded() {
        let first = transfer("a");
        assert_eq!(standing(None, None, true, Filed::Missing), None);
        assert_eq!(
            standing(Some(&first), None, false, Filed::Missing),
            Some(Standing::Due)
        );
        let mut kept = Advance::new("1".to_owned(), "advance-1".to_owned(), first.clone());
        let of = |kept: &Advance, live, filed| standing(Some(&first), Some(kept), live, filed);
        assert_eq!(of(&kept, true, Filed::Missing), Some(Standing::Live));
        assert_eq!(of(&kept, false, Filed::Missing), Some(Standing::Due));
        assert_eq!(standing(None, Some(&kept), false, Filed::Missing), None);
        kept.end = Some(End {
            handback: "x".to_owned(),
            digest: "y".to_owned(),
        });
        // Cut between the record and the file: the call writes the file again.
        assert_eq!(of(&kept, false, Filed::Missing), Some(Standing::Due));
        assert_eq!(of(&kept, false, Filed::There), Some(Standing::Unrecorded));
        assert_eq!(
            standing(None, Some(&kept), false, Filed::There),
            Some(Standing::Unrecorded)
        );
        assert_eq!(of(&kept, false, Filed::Recorded), None);
        assert_eq!(of(&kept, false, Filed::Refused), None);
        // A later owner's transfer is an operation of its own.
        let second = transfer("b");
        assert_eq!(
            standing(Some(&second), Some(&kept), false, Filed::Recorded),
            Some(Standing::Due)
        );
    }

    #[test]
    fn each_ending_is_a_hand_back_of_the_fixed_grammar() {
        use super::super::handback::v2::parse_owner_v2;
        let made = transfer("a");
        let clean = [
            "reviewers: review 1 of 3 (round 1) codex sonnet",
            "contested: 0",
            "settled: accepted 0 agreed 0 majority 0 tie 0 dropped 0",
            "rounds: 1",
            "blocking: 0",
            "other: 0",
        ]
        .map(|line| format!("handback {line}"));
        let text = handback(
            &made,
            &Ending::Agreed(clean.to_vec()),
            1,
            Some(&made.left()),
        )
        .expect("agreed");
        let read = parse_owner_v2(&text, "s1").expect("read");
        assert_eq!(read.owner.blocking, Some(0));
        assert_eq!(read.left.rest(), Some("the docs, of part 2"));
        for next in [
            "round 2 fix",
            "round 1 triage",
            "first review: a head\nmoved",
        ] {
            let text = handback(&made, &Ending::More(next.to_owned()), 0, None).expect(next);
            assert!(parse_owner_v2(&text, "s1").expect(next).next.is_some());
        }
        let infra = Ending::Escalate("infra https://ci/1".to_owned());
        assert!(handback(&made, &infra, 0, None).is_ok());
        let odd = Ending::Escalate("disputed x".to_owned());
        assert!(handback(&made, &odd, 0, None).is_err());
    }
}
