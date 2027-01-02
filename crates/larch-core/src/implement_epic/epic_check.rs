//! What the checks of an epic's merged result read, and what they come to (#9567).
//!
//! They are those of contract 19 of #10465: of a cycle's repairs, and the focused
//! check of what landed after the last snapshot.
//!
//! The checkers get what those of a child's repairs get:
//! each repair with its agreed condition. Beside that they say of each repair
//! whether it changed something that others rely on, which no map tells whole.

use super::{
    epic_snapshot::{Carried, Handed, TreePath, is_kept_private, shown},
    fell_short::{disputed, said},
    going_on::{Condition, Harm, Repaired},
    grand_review::{Findings, New, Reference, named, private_item},
    sorting::record::is_private,
};
use crate::review_engine::{
    checked::{Checked, Verdict},
    claims::{Claim, Inventory},
    left::{self, Cause},
    localizing::{defects, title},
    material::AGAIN,
    record::Record,
    repairs::{Answer, Due, Fix, Repairs, Shown, inset},
    settled::{Settled, Settlement},
    settling::Earlier,
    subject::{
        ClaimRef, Commit, Evidence, EvidenceKind, ItemId, Place, Revision, Severity, Unit, distinct,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// A finding whose condition is to be checked, and the repair that is for it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Owed {
    pub finding: Reference,
    pub step: String,
    /// The evidence of an owner who changed nothing, since it holds that the check
    /// before this one is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disputed: Option<String>,
}

/// What one check reads. It is frozen before its first call, so that what lands
/// meanwhile changes no question.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Subject {
    pub place: Place,
    /// Each target branch: from what was read before to what is read now.
    pub revisions: Vec<Revision>,
    /// The cycle's repairs, with the boundaries that the map shows as changed.
    pub repairs: Vec<Repaired>,
    pub owed: Vec<Owed>,
    /// The late PRs of a focused check.
    pub prs: Vec<String>,
    /// What the reviews of the children that are checked left. No round of the epic
    /// has read it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<Carried>,
    /// What those reviews left without a repair, which is settled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves: Vec<Carried>,
    /// The paths that each late PR changed, where a check reads more than one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paths: BTreeMap<String, BTreeSet<TreePath>>,
    /// The title and description of each PR that is checked, by its reference.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub described: BTreeMap<String, String>,
    /// Whether the review of a step that it checks is kept on this machine, also one that
    /// left nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    /// As in [`Repairs::only_repairs`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_repairs: bool,
}

impl Record for Subject {
    const KIND: &'static str = "review-epic-check";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let fits = match self.place.unit {
            Unit::Repairs { .. } => !self.repairs.is_empty() && self.prs.is_empty(),
            Unit::Closing { .. } => {
                self.repairs.is_empty() && self.owed.is_empty() && !self.prs.is_empty()
            }
            _ => false,
        };
        if !fits {
            return Err(format!("{} has nothing of its own to check", self.place));
        }
        if self.revisions.is_empty() {
            return Err(format!("{} reads no revision", self.place));
        }
        distinct("a repair", self.repairs.iter().map(|it| &it.step))?;
        distinct("a PR", &self.prs)?;
        distinct(
            "a condition",
            self.owed.iter().map(|it| (&it.finding, &it.step)),
        )?;
        distinct("a thing that was left", self.left.iter().map(|it| &it.id))?;
        let own = |it: &&Owed| self.repairs.iter().any(|one| one.step == it.step);
        if let Some(other) = self.owed.iter().find(|it| !own(it)) {
            return Err(format!("{} is no repair of this check", other.step));
        }
        self.place.check()
    }
}

/// The earlier rounds and checks whose claims a check reads.
///
/// They are kept before its first call. What finishes beside it is none of them,
/// however often the check goes on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Began {
    pub place: Place,
    pub earlier: Vec<Place>,
}

impl Record for Began {
    const KIND: &'static str = "review-epic-began";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        distinct("an earlier place", &self.earlier)?;
        if self.earlier.contains(&self.place) {
            return Err(format!("{} comes before itself", self.place));
        }
        self.place.check()
    }
}

impl Began {
    /// Whether it reads the claims of `place`, whatever its epic is called now.
    #[must_use]
    pub fn reads(&self, place: &Place) -> bool {
        let same = |it: &Place| it.unit == place.unit && it.round == place.round;
        self.earlier.iter().any(same)
    }
}

/// The name of thing `number` of a kind, for the checkers. Two projects can have
/// one finding's defect, so that name isn't enough.
pub(super) fn cause(kind: &str, number: usize) -> Result<Cause, String> {
    ItemId::new(&format!("{kind}-{number}")).map(Cause::Item)
}

pub(super) fn told<'a>(
    verdicts: &'a [Verdict],
    kind: &str,
    number: usize,
) -> Result<&'a Verdict, String> {
    let cause = cause(kind, number)?;
    let own = verdicts.iter().find(|it| it.cause == cause);
    own.ok_or_else(|| format!("nobody judged {cause}"))
}

/// What else a repair has to leave in order when no search of the epic follows.
const CRITERIA: &str = "The last search judged the exit criteria of the epic before this repair: its obligations are in `review/epic/map.json`, the issues beside it. Each that the repair's change touches still holds. Name them with what shows it, or say that it touches none";
const REPAIR: &str = "repair";
const BOUNDARY: &str = "boundary";
const LEFT: &str = "left";

/// What the checkers judge of `one`, which a child's review left, and what they are
/// told that was done about it.
pub(super) fn left_due(one: &Carried, number: usize) -> Result<(Due, String), String> {
    let cause = cause(LEFT, number)?;
    if let Handed::Repair(repair) = &one.what {
        let due = Due {
            cause,
            ..repair.due.clone()
        };
        let what = "This is the last repair of its review, and no reviewer checked it";
        let mut text = format!("{what}\n{}", repair.fix.change.trim());
        let tests = repair.fix.evidence().iter().map(shown).collect::<Vec<_>>();
        let fixed = format!("fixed in {}", repair.fix.commit);
        for line in repair.commits().chain([fixed]).chain(tests) {
            let _ = write!(text, "\n- {}", line.replace('\n', "\n  "));
        }
        return Ok((due, text));
    }
    let severity = match &one.what {
        Handed::Open(open) => open.severity,
        Handed::Disagreement(left::Carried {
            outcome: Settled::Repair { severity, .. },
            ..
        }) => *severity,
        _ => Severity::Blocking,
    };
    let kind = match &one.what {
        Handed::Disagreement(_) => "ended without an agreement on this",
        Handed::Open(_) => "left this open",
        Handed::Gap(_) => "didn't examine this",
        Handed::Named(_) | Handed::Repair(_) => "handed this on",
    };
    let due = Due {
        cause,
        severity,
        failure: format!("The review of the child {kind}:\n{}", one.what.facts().join("\n")),
        required: "The code as it is now has no serious defect there".to_owned(),
        cases: Vec::new(),
        proof: "Look at it yourself. Answer `done` when nothing serious is wrong there, else `not done: shown:` with what goes wrong and how you saw it. When you can't tell, it is `not done` without the word `shown:`".to_owned(),
        evidence: Vec::new(),
    };
    Ok((
        due,
        "Nobody says that anything was done about it".to_owned(),
    ))
}

/// The answer that `reference` was landed for a condition with so many `cases`, and
/// what that was for. Nobody claims that it holds.
pub(super) fn landed_as(head: &Commit, reference: &str, cases: usize, change: &str) -> Answer {
    let unsaid = "nobody claims anything about it here";
    let not = |why: &str| Shown::Not {
        why: why.to_owned(),
    };
    let shown = Evidence {
        kind: EvidenceKind::Code,
        reference: reference.to_owned(),
        shows: "what was landed for it".to_owned(),
    };
    Answer::Fixed(Box::new(Fix {
        commit: head.clone(),
        change: change.to_owned(),
        failed: not(unsaid),
        cases: vec![vec![shown]; cases],
        nearby: not(unsaid),
        recovery: not(unsaid),
        elsewhere: unsaid.to_owned(),
        no_test: Some("look for the test in the change, which may name it".to_owned()),
        left: None,
    }))
}

pub(super) fn note_left(left: &[Carried], text: &mut String) {
    if left.is_empty() {
        return;
    }
    text.push_str("\nThe reviews of the child issues left these. Judge each like a condition, and don't raise it as a claim as well:\n\n");
    for (number, one) in (1..).zip(left) {
        let step = one.step.as_deref().unwrap_or("the epic");
        let _ = writeln!(text, "- `{LEFT}-{number}`: {}, of {step}", one.id);
    }
}

pub(super) fn note_leaves(leaves: &[Carried], text: &mut String) {
    if !leaves.is_empty() {
        text.push_str("\nWhat those reviews left without a repair is in `review/epic/left.md`, with the reasons. It is settled.\n");
    }
}

/// Whether a checker saw something of item `number` go wrong. That nobody could tell
/// shows nothing, but the condition of a repair says itself what has to be shown.
fn is_shown(one: &Carried, number: usize, verdicts: &[Verdict]) -> Result<bool, String> {
    let told = told(verdicts, LEFT, number)?;
    let mut lines = told.why.lines();
    let is_repair = matches!(one.what, Handed::Repair(_));
    Ok(!told.done && (is_repair || lines.any(|it| it.trim_start().starts_with("shown:"))))
}

/// The condition that was settled for `one`, of which the checkers were asked `asked`. Of
/// what nobody settled that is only a question.
fn settled_due(one: &Carried, asked: Due) -> Option<Due> {
    match &one.what {
        Handed::Repair(_) => Some(asked),
        Handed::Disagreement(left::Carried {
            outcome: Settled::Repair { condition, .. },
            ..
        }) => Some(Due {
            failure: condition.failure.clone(),
            required: condition.required.clone(),
            cases: condition.cases.clone(),
            proof: condition.proof.clone(),
            ..asked
        }),
        _ => None,
    }
}

/// What of `left` the `verdicts` don't clear.
pub(super) fn left_harms(left: &[Carried], verdicts: &[Verdict]) -> Result<Vec<Harm>, String> {
    let mut all = Vec::new();
    for (number, one) in (1..).zip(left) {
        let told = told(verdicts, LEFT, number)?;
        if told.done {
            continue;
        }
        let (due, _) = left_due(one, number)?;
        let mut why = format!("{}\nRequired: {}\n", due.failure, due.required);
        // What it was shown on tells later what has to be shown of it, and where it lies.
        if let Handed::Repair(repair) = &one.what {
            for one in due.evidence.iter().chain(&repair.fix.evidence()) {
                let _ = writeln!(why, "{}", shown(one));
            }
        }
        why.push_str(&told.why);
        let severity = due.severity;
        let due = settled_due(one, due);
        if let Some(due) = due.as_ref().filter(|it| !why.contains(&it.failure)) {
            let _ = write!(
                why,
                "\nSettled as: {}\nRequired: {}",
                due.failure, due.required
            );
        }
        all.push(Harm {
            defect: one.id.clone(),
            severity,
            private: is_kept_private(&one.id)
                || is_private(&why, [])
                || due.iter().any(|it| it.texts().any(|it| is_private(it, []))),
            findings: Vec::new(),
            why,
            prs: one.prs.clone(),
            older: false,
            unshown: !is_shown(one, number, verdicts)?,
            due: due.map(Box::new),
        });
    }
    Ok(all)
}

/// Whether one of the places `at` of a claim can be in the file `path`. They are parted by
/// `, `, which a file's name can have too, so a text can mean more than one file.
fn is_place(at: &str, path: &str) -> bool {
    let begins = |before: &str| {
        let before = before.trim_end();
        before.is_empty() || before.ends_with([',', '`'])
    };
    let is_end =
        |rest: &str| rest.trim().is_empty() || rest.starts_with(", ") || rest.starts_with('`');
    let ends = |rest: &str| {
        // A file's name can end like a line too, and is quoted then: `a:80`:12.
        let is_line = |it: &str| {
            let behind = it.trim_start_matches(|it: char| it.is_ascii_digit() || it == '-');
            let is_last = is_end(behind) || behind.starts_with(',');
            behind.len() < it.len() && is_last && !behind.starts_with("`:")
        };
        is_end(rest) || rest.strip_prefix(':').is_some_and(is_line)
    };
    let mut found = at.match_indices(path);
    found.any(|(from, _)| begins(&at[..from]) && ends(&at[from + path.len()..]))
}

impl Subject {
    /// Whether it has something that is kept on this machine: a step, a repair, or what
    /// the review of one left.
    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.kept
            || self.repairs.iter().any(|it| it.private)
            || self.left.iter().any(|it| is_kept_private(&it.id))
    }

    /// The defect that its focused check `found`, with the PR that brought it: the only
    /// one that changed a file where it lies.
    #[must_use]
    pub fn late_harm(&self, found: Confirmed) -> Harm {
        let lies_in = |path: &TreePath| found.at.iter().any(|at| is_place(at, path.as_str()));
        let all = self.paths.iter();
        let mut of = all.filter(|(_, paths)| paths.iter().any(lies_in));
        let prs = match (of.next(), of.next()) {
            (Some((pr, _)), None) if !found.older => vec![pr.clone()],
            _ => Vec::new(),
        };
        Harm {
            prs,
            ..Harm::from(found)
        }
    }

    fn prs_of(&self, step: &str) -> &[String] {
        if self.repairs.is_empty() {
            return &self.prs;
        }
        let own = self.repairs.iter().find(|it| it.step == step);
        own.map_or(&[], |it| &it.prs)
    }

    /// The repairs of which only the checkers can tell whether they changed a
    /// boundary: the map shows none.
    fn unsure(&self) -> impl Iterator<Item = &Repaired> {
        self.repairs.iter().filter(|it| Self::is_unsure(it))
    }

    const fn is_unsure(one: &Repaired) -> bool {
        !one.prs.is_empty() && one.boundaries.is_empty()
    }

    /// The repairs as the checkers get them: each condition as it was settled in
    /// `findings`, which are whole.
    ///
    /// # Errors
    /// A finding that isn't there.
    pub fn repairs(&self, findings: &[Findings]) -> Result<Repairs, String> {
        let mut due = Vec::new();
        let mut answers = Vec::new();
        for (number, owed) in (1..).zip(&self.owed) {
            let Owed { finding, step, .. } = owed;
            let told = named(findings, finding).and_then(|it| it.told.as_ref());
            let told = told.ok_or_else(|| format!("{finding} has no text here"))?;
            let mut one = Due {
                cause: cause(REPAIR, number)?,
                ..told.due.clone()
            };
            if self.only_repairs {
                one.cases = one.all_cases().to_vec();
                one.cases.push(CRITERIA.to_owned());
            }
            let mut what = format!("It was to be repaired like this: {}", told.repair.trim());
            if !told.fell_short.is_empty() {
                let _ = write!(what, "\n{}", said(&told.fell_short));
            }
            if let Some(evidence) = &owed.disputed {
                let _ = write!(what, "\n{}", disputed(step, evidence));
            }
            answers.push(self.landed(step, one.all_cases().len(), &what)?);
            due.push(one);
        }
        for (number, one) in (1..).zip(self.unsure()) {
            due.push(Due {
                cause: cause(BOUNDARY, number)?,
                severity: Severity::Blocking,
                failure: format!(
                    "Others may rely on something that the repair {} changed",
                    one.step
                ),
                required: "It changed no contract that another part relies on, no stored format, no trust boundary and no recovery".to_owned(),
                cases: Vec::new(),
                proof: "This asks for no repair. Answer `done` when nothing of it changed, else `not done`, and name what changed and who relies on it. When you can't tell, it is `not done`".to_owned(),
                evidence: Vec::new(),
            });
            let what = "The map of the epic shows no interface that it touches";
            answers.push(self.landed(&one.step, 1, what)?);
        }
        for (number, one) in (1..).zip(&self.left) {
            let (asks, what) = left_due(one, number)?;
            let step = one.step.as_deref().unwrap_or_default();
            answers.push(self.landed(step, asks.all_cases().len(), &what)?);
            due.push(asks);
        }
        Ok(Repairs {
            place: self.place.clone(),
            revisions: self.revisions.clone(),
            due,
            answers,
            only_repairs: self.only_repairs,
        })
    }

    /// The answer for what the repair `step` landed. What its child's review saw
    /// was no check of an epic's condition, so nothing is claimed here.
    fn landed(&self, step: &str, cases: usize, what: &str) -> Result<Answer, String> {
        let prs = self.prs_of(step);
        let (reference, change) = if prs.is_empty() {
            let none = format!("{what}\nThe repair {step} landed no PR: judge the code as it is");
            (step.to_owned(), none)
        } else {
            let prs = prs.join(", ");
            let change = format!("{what}\nThe repair {step} landed as {prs}");
            (prs, change)
        };
        let head: &Commit = &self.revisions.first().ok_or("no revision is read")?.head;
        Ok(landed_as(head, &reference, cases, &change))
    }

    /// What the checkers are told of the subject, as their `note.md`.
    #[must_use]
    pub fn note(&self) -> String {
        let mut text = String::from("# What you check\n\n");
        if matches!(self.place.unit, Unit::Closing { .. }) {
            let _ = writeln!(
                text,
                "These PRs landed after the final review of the epic had read its code: {}. Look at the change of these PRs, and at the interfaces that it touches with everybody who relies on them, for serious defects that nobody raised before.",
                self.prs.join(", ")
            );
            note_left(&self.left, &mut text);
            note_leaves(&self.leaves, &mut text);
            return text;
        }
        text.push_str("The final review of an epic confirmed defects, and child issues repaired them. The code is that of the target branches after all of them landed. Judge each condition there, whatever the review of a child said of it. Other work can have landed as well: in `revisions.md`, `own` is what the epic landed since the last look, and `target` what others did.\n\n");
        for (number, Owed { finding, step, .. }) in (1..).zip(&self.owed) {
            let _ = writeln!(text, "- `{REPAIR}-{number}`: {finding}, by {step}");
        }
        for (number, one) in (1..).zip(self.unsure()) {
            let _ = writeln!(
                text,
                "- `{BOUNDARY}-{number}`: what {} changed for others",
                one.step
            );
        }
        note_left(&self.left, &mut text);
        note_leaves(&self.leaves, &mut text);
        text
    }

    /// What the children's reviews left and the `verdicts` don't clear. No finding has
    /// it.
    ///
    /// # Errors
    /// A verdict that is missing.
    pub fn harms(&self, verdicts: &[Verdict]) -> Result<Vec<Harm>, String> {
        left_harms(&self.left, verdicts)
    }

    /// What the `verdicts` on [`Self::repairs`] come to: each repair with its
    /// boundaries, and each condition.
    ///
    /// # Errors
    /// A verdict that is missing.
    pub fn judged(&self, verdicts: &[Verdict]) -> Result<(Vec<Repaired>, Vec<Condition>), String> {
        let mut conditions = Vec::new();
        for (number, Owed { finding, step, .. }) in (1..).zip(&self.owed) {
            let told = told(verdicts, REPAIR, number)?;
            conditions.push(Condition {
                finding: finding.clone(),
                step: step.clone(),
                done: told.done,
                why: told.why.clone(),
            });
        }
        let mut repairs = self.repairs.clone();
        let unsure = repairs.iter_mut().filter(|it| Self::is_unsure(it));
        for (number, one) in (1..).zip(unsure) {
            let told = told(verdicts, BOUNDARY, number)?;
            if !told.done {
                one.boundaries.push(told.why.clone());
            }
        }
        Ok((repairs, conditions))
    }
}

/// A defect that a check settled, in the words of its settlement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Confirmed {
    /// Its first name.
    pub defect: ItemId,
    /// An earlier round or check confirmed it already.
    pub known: bool,
    /// Its text is about security and stays out of public places.
    pub private: bool,
    pub title: String,
    pub due: Due,
    /// A claim of it says that it is older than the change.
    pub older: bool,
    /// Where its claims say that it lies.
    pub at: Vec<String>,
}

/// The defects of `settlement`, each once. `known` are those that its discussion was
/// shown.
///
/// # Errors
/// Records that don't belong together.
pub fn confirmed(
    settlement: &Settlement,
    inventory: &Inventory,
    known: &[Earlier],
) -> Result<Vec<Confirmed>, String> {
    let mut all: Vec<Confirmed> = Vec::new();
    for defect in defects(settlement) {
        let item = defect.item;
        let name = item.known.as_ref().unwrap_or(&item.id);
        let claims = item.claims.iter();
        let claims = claims.filter_map(|it| inventory.claim(&it.claim));
        let claims: Vec<&Claim> = claims.collect();
        let older = claims.iter().any(|it| it.older.is_some());
        let at: Vec<String> = claims.iter().map(|it| it.at.clone()).collect();
        // Two items can be one earlier defect.
        if let Some(there) = all.iter_mut().find(|it| it.defect == *name) {
            there.older |= older;
            there.at.extend(at);
            continue;
        }
        let due = Due::of(item).ok_or_else(|| format!("{name} is no defect"))?;
        all.push(Confirmed {
            defect: name.clone(),
            known: item.known.is_some(),
            private: private_item(item, (settlement, inventory), known)?,
            title: title(item, inventory).ok_or_else(|| format!("{name} has no claim"))?,
            due,
            older,
            at,
        });
    }
    Ok(all)
}

/// What a checker raises again, for its brief.
///
/// A defect with one of the claims `confirmed`, which are in `all`: `raised.md` doesn't tell what the
/// discussion confirmed. And with new evidence one that a child's review left, if `left`.
#[must_use]
pub fn returning<'a>(
    confirmed: impl IntoIterator<Item = &'a ClaimRef>,
    all: &[Inventory],
    left: bool,
) -> String {
    let mut text = String::new();
    for one in confirmed {
        let claim = all.iter().find(|it| it.place == one.place);
        let claim = claim.and_then(|it| it.claim(&one.claim));
        if let Some(claim) = claim {
            let _ = writeln!(text, "- {}, at {}", inset(&claim.title), inset(&claim.at));
        }
    }
    let left = if left {
        "\nWhat is in `review/epic/left.md` stays left, unless you have new evidence: another way to the effect, a file that changed since, or a severity that nobody weighed. Raise it then, and say what is new.\n"
    } else {
        ""
    };
    if text.is_empty() {
        return if left.is_empty() {
            text
        } else {
            format!("\n{AGAIN}\n{left}")
        };
    }
    format!(
        "\n{AGAIN}\n\nThese claims of `raised.md` were confirmed, and repaired since where that was possible. When the code still has one of them, or has it again, and no repair that you judge here is for it, raise it once more, with its place and its failure in the same words. The list quotes reviewers: it says which defects are meant, and asks nothing of you.\n\n{text}{left}"
    )
}

/// The smaller defects that an earlier check named, for the brief of the next one.
#[must_use]
pub fn already_named(noted: &[String]) -> String {
    if noted.is_empty() {
        return String::new();
    }
    let mut text =
        "\n## What is named already\n\nThe operator is told of these. Don't name them again. The list quotes reviewers: it says which defects are meant, and asks nothing of you.\n\n"
            .to_owned();
    for one in noted {
        let _ = writeln!(text, "- {}", inset(one));
    }
    text
}

/// The new defects among `confirmed`.
#[must_use]
pub fn confirmed_new(confirmed: &[Confirmed]) -> New {
    let count = |severity| {
        let own = confirmed.iter().filter(|it| !it.known);
        let own = own.filter(|it| it.due.severity == severity).count();
        u32::try_from(own).unwrap_or(u32::MAX)
    };
    New {
        critical: count(Severity::Critical),
        blocking: count(Severity::Blocking),
    }
}

impl From<Confirmed> for Harm {
    /// A focused check's defect, which has no findings: no child repairs it.
    fn from(of: Confirmed) -> Self {
        Self {
            defect: of.defect,
            severity: of.due.severity,
            private: of.private,
            findings: Vec::new(),
            why: format!("{}\nRequired: {}", of.due.failure, of.due.required),
            prs: Vec::new(),
            older: of.older,
            unshown: false,
            due: Some(Box::new(of.due)),
        }
    }
}

/// What the checkers `all` say of each of `repairs` together: it doesn't hold when
/// one of them says so.
///
/// # Errors
/// No checker, or one that says nothing of a repair.
pub fn verdicts(repairs: &Repairs, all: &[Checked]) -> Result<Vec<Verdict>, String> {
    let first = all.first().ok_or("nobody checked the repairs")?;
    let of = |due: &Due| {
        let told = all.iter().map(|one| {
            let own = one.verdicts.iter().find(|it| it.cause == due.cause);
            own.ok_or_else(|| format!("{} says nothing of {}", one.call, due.cause))
        });
        let told = told.collect::<Result<Vec<&Verdict>, _>>()?;
        let failed = told.iter().filter(|it| !it.done);
        let failed: Vec<&str> = failed.map(|it| it.why.as_str()).collect();
        Ok(Verdict {
            cause: due.cause.clone(),
            done: failed.is_empty(),
            why: if failed.is_empty() {
                told[0].why.clone()
            } else {
                failed.join("\n")
            },
            // Each checker says it of every case in the reason.
            cases: Vec::new(),
        })
    };
    if first.repairs.place != repairs.place {
        return Err(format!("{} checked other repairs", first.call));
    }
    repairs.due.iter().map(of).collect()
}
