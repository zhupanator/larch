//! The disposition record of a round's new findings (#9990): the judge's
//! calls as they are saved, the record made of them, and the findings it
//! leaves for the triage and the check's list.
//!
//! Each call that ended leaves one file, `sort-<n>-<cli>-<attempt>.md`, and
//! `sort-<n>.md` is made of those alone, so a reader makes it again and
//! compares. Both name the round's record, which holds the step, bases and
//! heads, and the claims, by digests.

use super::super::panel_answer::key_mark;
use super::{Claim, Inventory, Raised, Route, Subject, Verdict, read_answer};
use crate::implement_epic::{
    epic_snapshot::{CHANGED, Carried, Handed, is_kept_private},
    grand_review::private_item,
    inputs::{self, Inputs, digest},
    panel_pins::Cli,
    reviewed::reviewer_file,
    rounds,
    table::project_of,
};
use crate::{
    redact_issue_text_outbound,
    review_engine::{
        asking::severity as grade,
        claims,
        discussion::{Earlier, Sources},
        localizing::{project_in, projects_in, stays_in},
        posted::is_sensitive,
        record::{RecordRef, write},
        settled::{Settled, Settlement},
        sorting::places,
        subject::{ClaimId, ClaimRef, Evidence, FindingRef, Revision, check_evidence, filled},
    },
    triage_text_is_security_sensitive,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

type Files = BTreeMap<String, String>;

/// The judge's calls in order: its one retry, then one of the substitute.
pub const CALLS: [(Cli, u8); 3] = [(Cli::Opus, 1), (Cli::Opus, 2), (Cli::Sonnet, 1)];

/// The name of round `round`'s record.
#[must_use]
pub fn file(round: u32) -> String {
    format!("sort-{round}.md")
}

/// The name of one ended call's file.
#[must_use]
pub fn call_file(round: u32, (cli, attempt): (Cli, u8)) -> String {
    format!("sort-{round}-{}-{attempt}.md", cli.as_str())
}

/// A new finding's heading in a reviewer's file: its number and title. In a
/// check only a `(new)` one is new.
fn new_finding(line: &str, check: bool) -> Option<(u32, &str)> {
    let (number, _) = rounds::finding_heading(line)?;
    let (_, title) = line.split_once("blocking: ")?;
    let title = title.trim();
    if check {
        title
            .strip_suffix("(new)")
            .map(|title| (number, title.trim_end()))
    } else {
        Some((number, title))
    }
}

/// The new findings of `finder`'s file.
fn raised_in(finder: &str, text: &str) -> Vec<Raised> {
    let check = rounds::is_check(text);
    let mut raised: Vec<Raised> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if rounds::finding_heading(line).is_some() {
            let new = new_finding(line, check);
            inside = new.is_some();
            raised.extend(new.map(|(number, title)| Raised {
                finder: finder.to_owned(),
                number,
                title: title.to_owned(),
                text: String::new(),
            }));
        } else if inside && let Some(last) = raised.last_mut() {
            last.text.push_str(line);
            last.text.push('\n');
        }
    }
    raised
}

/// The claims of round `round`: every reviewer's new findings, merged.
#[must_use]
pub fn inventory(files: &Files, round: u32) -> Inventory {
    let raised: Vec<Raised> = files
        .iter()
        .filter_map(|(name, text)| Some((reviewer_file(name)?, text)))
        .filter(|((of, _), _)| *of == round)
        .flat_map(|((_, finder), text)| raised_in(finder, text))
        .collect();
    Inventory::collect(&raised)
}

/// A claim's findings as the triage's `raised:` names them.
#[must_use]
pub fn sources(claim: &Claim) -> String {
    claim
        .from
        .iter()
        .map(|(finder, number)| format!("{finder}-{number}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Claims one judge decides, with what they are bound to and the names of
/// their files: a round's, or an audit's.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub inventory: Inventory,
    subject: Subject,
    /// The digests every file of theirs starts with.
    bound: String,
    /// What their files' names start with.
    stem: String,
    /// What to do when a file sorted other claims.
    stale: &'static str,
}

impl Batch {
    /// Claims read from `inputs`, the text that holds them and their revision.
    pub(crate) fn new(
        inventory: Inventory,
        subject: Subject,
        inputs: &str,
        stem: String,
        stale: &'static str,
    ) -> Self {
        let mut claims = inventory.blinded();
        for claim in &inventory.claims {
            let _ = writeln!(claims, "{}: {}", claim.id, sources(claim));
        }
        Self {
            inventory,
            subject,
            bound: format!("inputs: {}\nclaims: {}\n", digest(inputs), digest(&claims)),
            stem,
            stale,
        }
    }

    /// Round `round`'s, bound to its record; `None` with no new finding.
    ///
    /// # Errors
    /// Claims with no record of the round, and a sorting's file with no claim
    /// left: a reviewer's file changed after it.
    pub fn of_round(files: &Files, round: u32) -> Result<Option<Self>, String> {
        let inventory = inventory(files, round);
        if inventory.claims.is_empty() {
            let names = CALLS.map(|call| call_file(round, call)).into_iter();
            return names
                .chain([file(round)])
                .find(|name| files.contains_key(name))
                .map_or(Ok(None), |name| {
                    Err(format!(
                        "{name} sorted new findings, and round {round}'s reviewers' files hold none: `round-fetch` them, or take a new review round"
                    ))
                });
        }
        let name = Inputs::file(round);
        let record = files.get(&name).ok_or_else(|| {
            format!("round {round} has no {name}: its claims are bound to nothing")
        })?;
        Ok(Some(Self::new(
            inventory,
            Subject::Change,
            record,
            format!("sort-{round}"),
            "sorted other claims or another round's inputs: take a new review round",
        )))
    }

    /// The name of their record.
    #[must_use]
    pub fn file(&self) -> String {
        format!("{}.md", self.stem)
    }

    /// The name of one ended call's file.
    #[must_use]
    pub fn call_file(&self, (cli, attempt): (Cli, u8)) -> String {
        format!("{}-{}-{attempt}.md", self.stem, cli.as_str())
    }

    /// The file of an ended call: `result` is the judge's whole answer, or why
    /// there is none that counts. An answer with a fault is a failed call.
    #[must_use]
    pub fn call_text(&self, (start, end): (&str, &str), result: &Result<String, String>) -> String {
        let mut text = format!("{}start: {start}\nend: {end}\n", self.bound);
        let read = result.as_ref().map_err(Clone::clone).and_then(|answer| {
            // Its file could not be posted (#10119).
            crate::private_key_line(answer).map_or_else(
                || read_answer(&self.inventory, self.subject, answer),
                |line| Err(format!("the answer's {}", key_mark(line))),
            )
        });
        match read {
            Ok(verdicts) => {
                text.push_str("result: ok\n");
                for verdict in verdicts {
                    let _ = writeln!(text, "{}", verdict.line());
                }
            }
            Err(why) => {
                let why: Vec<&str> = why.split_whitespace().collect();
                let _ = writeln!(text, "result: failed {}", why.join(" "));
            }
        }
        text
    }

    /// An ended call as its file tells it.
    fn read_call(&self, name: &str, text: &str) -> Result<Result<Vec<Verdict>, String>, String> {
        let rest = text
            .strip_prefix(&self.bound)
            .ok_or_else(|| format!("{name} {}", self.stale))?;
        let mut lines = rest.lines();
        let mut next = |key: &str| {
            lines
                .next()
                .and_then(|line| line.strip_prefix(key))
                .ok_or_else(|| format!("{name} is not in its form: no `{key}` line in its place"))
        };
        next("start: ")?;
        next("end: ")?;
        let result = next("result: ")?;
        if let Some(why) = result.strip_prefix("failed ") {
            return Ok(Err(why.to_owned()));
        }
        if result != "ok" {
            return Err(format!("{name} has the unknown result `{result}`"));
        }
        let answer: Vec<&str> = lines.collect();
        if let Some(line) = crate::private_key_line(text) {
            return Err(format!(
                "{name}'s {}: move it, any later call's file and {} aside and run this again, and the judge is asked again",
                key_mark(line),
                self.file()
            ));
        }
        read_answer(&self.inventory, self.subject, &answer.join("\n"))
            .map(Ok)
            .map_err(|why| format!("{name} holds no whole answer: {why}"))
    }

    /// Where their sorting is, by its calls' files alone.
    ///
    /// # Errors
    /// A call's file in another form or of other claims, and a file of theirs
    /// with one before it missing: that call was made, so it is not due.
    pub fn state(&self, files: &Files) -> Result<State, String> {
        let mut calls = String::new();
        let mut verdicts = None;
        for (at, (cli, attempt)) in CALLS.into_iter().enumerate() {
            let name = self.call_file((cli, attempt));
            let Some(text) = files.get(&name) else {
                let later = CALLS[at + 1..].iter().map(|call| self.call_file(*call));
                return later
                    .chain([self.file()])
                    .find(|later| files.contains_key(later))
                    .map_or(Ok(State::Due(cli, attempt)), |later| {
                        Err(format!(
                            "{later} is there and {name}, of a call before it, is missing: restore {name}"
                        ))
                    });
            };
            let read = self.read_call(&name, text)?;
            let result = read
                .as_ref()
                .map_or_else(|why| format!("failed {why}"), |_| "ok".to_owned());
            let _ = writeln!(calls, "call: {} {attempt} {result}", cli.as_str());
            if let Ok(read) = read {
                verdicts = Some(read);
                break;
            }
        }
        let count = |route| {
            verdicts.iter().flatten().fold(0, |sum, verdict: &Verdict| {
                sum + u32::from(verdict.decision.route() == route)
            })
        };
        let all = self.inventory.claims.len();
        let mut text = format!(
            "{}{calls}sorted: claims {all} keep {} file {} discard {} unfiltered {}\n",
            self.bound,
            count(Route::Keep),
            count(Route::File),
            count(Route::Discard),
            if verdicts.is_none() { all } else { 0 },
        );
        for verdict in verdicts.iter().flatten() {
            let _ = writeln!(text, "{}", verdict.line());
        }
        for claim in &self.inventory.claims {
            let _ = writeln!(text, "raised {}: {}", claim.id, sources(claim));
        }
        Ok(State::Ended(Sorted {
            inventory: self.inventory.clone(),
            verdicts,
            text,
        }))
    }

    /// Their record, held to its calls.
    ///
    /// # Errors
    /// Claims not sorted to the end, which `unsorted` says, and a record
    /// missing or altered.
    pub fn read(&self, files: &Files, unsorted: &str) -> Result<Sorted, String> {
        let name = self.file();
        match self.state(files)? {
            State::Empty | State::Due(..) => Err(unsorted.to_owned()),
            State::Ended(sorted) => match files.get(&name) {
                Some(text) if *text == sorted.text => Ok(sorted),
                Some(_) => Err(format!("{name} is not what its calls' files make")),
                None => Err(format!("there is no {name}: {unsorted}")),
            },
        }
    }
}

/// What became of a round's claims.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sorted {
    pub inventory: Inventory,
    /// A decision a claim, in their order; `None` when every call failed and
    /// the claims go on unfiltered.
    pub verdicts: Option<Vec<Verdict>>,
    /// The record's text.
    pub text: String,
}

/// How far a round's sorting is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum State {
    /// No new finding: nothing to sort, and no record.
    Empty,
    /// This call is next.
    Due(Cli, u8),
    Ended(Sorted),
}

/// Where round `round`'s sorting is, by its calls' files alone.
///
/// # Errors
/// A round with claims and no record, and a call's file in another form or of
/// other claims.
pub fn state(files: &Files, round: u32) -> Result<State, String> {
    Batch::of_round(files, round)?.map_or(Ok(State::Empty), |batch| batch.state(files))
}

/// Round `round`'s record, held to its calls; `None` for a round with no new
/// finding.
///
/// # Errors
/// Claims not sorted to the end, and a record missing or altered.
pub fn read(files: &Files, round: u32) -> Result<Option<Sorted>, String> {
    let unsorted = format!(
        "round {round}'s new findings are not sorted: run the review command of round {round} again"
    );
    Batch::of_round(files, round)?
        .map(|batch| batch.read(files, &unsorted))
        .transpose()
}

impl Sorted {
    /// The claims that go `route`; an unfiltered one is kept by no decision.
    pub fn routed(&self, route: Route) -> impl Iterator<Item = &Claim> {
        self.inventory
            .claims
            .iter()
            .enumerate()
            .filter_map(move |(at, claim)| {
                let to = match &self.verdicts {
                    Some(verdicts) => verdicts.get(at)?.decision.route(),
                    None => Route::Keep,
                };
                (to == route).then_some(claim)
            })
    }

    /// Whether `finder`'s finding `number` stays for settlement.
    #[must_use]
    pub fn retains(&self, finder: &str, number: u32) -> bool {
        self.routed(Route::Keep).any(|claim| {
            claim
                .from
                .iter()
                .any(|(who, of)| who == finder && *of == number)
        })
    }
}

/// An older defect the judge sent to be filed (`FILE`), with its round and the
/// judge's line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Older {
    pub round: u32,
    pub claim: Claim,
    pub line: String,
}

impl Older {
    /// The line a filing carries, so that a run again knows it.
    #[must_use]
    pub fn marker(&self, epic: &str, step: &str) -> String {
        format!(
            "<!-- implement-epic:sorted:{step}:round-{} {} in {epic} -->",
            self.round, self.claim.id
        )
    }

    /// The issue's title: the claim's, as a table cell takes it, redacted.
    ///
    /// # Errors
    /// It can't be redacted.
    pub fn title(&self) -> Result<String, String> {
        // Whole first, as in `fitted`.
        let title = redact_issue_text_outbound(&self.claim.title).map_err(|it| it.to_string())?;
        let words: Vec<&str> = title
            .split(|c: char| c.is_whitespace() || c == '|')
            .filter(|word| !word.is_empty())
            .collect();
        Ok(words.join(" ").chars().take(TITLE_LIMIT).collect())
    }
}

/// One issue that protocol 3's judge sent to be filed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Filing {
    pub older: Older,
    /// It is about security, or may be. Then it goes to no forge: it stays in
    /// the review's own record.
    pub private: bool,
    /// The one project that it lies in, `None` when that can't be told. Then it
    /// isn't filed.
    pub project: Option<String>,
    /// What its reports say is of another item too: one claim that was split.
    pub shared: bool,
    /// The files it lies in, by their paths in the project.
    pub files: BTreeSet<String>,
}

/// An older defect in the session agent's words, for the people of its project
/// alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Words {
    pub title: String,
    pub failure: String,
    pub evidence: Vec<Evidence>,
}

impl Filing {
    /// This filing with `words` in place of all that the review said, in an epic
    /// that lands in `projects`.
    ///
    /// # Errors
    /// Blank words, no evidence, no project, and what is of another project. Words
    /// about security are never refused: they make the filing private.
    pub fn worded(&self, words: &Words, projects: &[String]) -> Result<Self, String> {
        let what = &self.older.claim.id;
        let own = (self.project.as_deref()).ok_or_else(|| format!("{what} has no project"))?;
        let mut said = vec![words.title.as_str(), &words.failure];
        said.extend((words.evidence.iter()).flat_map(|it| [it.reference.as_str(), &it.shows]));
        let mut one = self.clone();
        one.private |= is_private(&said.join("\n"), []);
        if one.private {
            return Ok(one);
        }
        filled(what, "title", &words.title)?;
        filled(what, "failure", &words.failure)?;
        check_evidence(what, &words.evidence, true)?;
        stays_in(what, own, (&said, &words.evidence), projects)?;
        let lines = shown(&words.evidence).collect();
        let (texts, line) = fitted(vec![words.failure.clone()], lines)?;
        words.title.clone_into(&mut one.older.claim.title);
        one.older.claim.texts = texts;
        one.older.line = line;
        Ok(one)
    }
}

fn shown(evidence: &[Evidence]) -> impl Iterator<Item = String> {
    (evidence.iter()).map(|it| format!("{}: {}", it.reference, it.shows))
}

/// The files that a claim lies in, `at` as it says so, without a tree's name.
fn files(at: &str) -> impl Iterator<Item = String> {
    let words = at.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '`'));
    words.flat_map(|word| {
        let inside = project_in(word).and_then(|_| word.split_once('/'));
        places(inside.map_or(word, |(_, path)| path)).map(|(path, _)| path.to_owned())
    })
}

/// Whether a finding `at` a place, of which `said` tells, is on `item`, as far as its
/// words show: it names it, or lies in a file that the item names.
#[must_use]
pub fn is_on(item: &Carried, at: &str, said: &[&str]) -> bool {
    let facts = item.what.facts();
    let told: BTreeSet<String> = facts
        .iter()
        .flat_map(|it| words(it))
        .map(|it| it.0)
        .collect();
    // A path can have any character, so it is looked for whole.
    let is_changed = match &item.what {
        Handed::Repair(repair) => {
            let mut paths = repair.changes.iter().flat_map(|it| &it.paths);
            paths.any(|it| at.contains(it.as_str()))
        }
        Handed::Open(open) => {
            let mut lines = open.why.lines();
            lines.any(|it| it.strip_prefix(CHANGED).is_some_and(|it| at.contains(it)))
        }
        _ => false,
    };
    // A file at the root can have a name like any word: alone it is a place.
    let mut alone = at.split([',', ';']).map(str::trim);
    is_changed
        || at.contains(item.id.as_str())
        || said.iter().any(|it| it.contains(item.id.as_str()))
        || words(at).any(|(it, is_path)| is_path && told.contains(&it))
        || alone.any(|it| {
            !it.contains(char::is_whitespace) && words(it).any(|(it, _)| told.contains(&it))
        })
}

/// The words of `text`, each as the path in a tree that it can be, and whether it looks
/// like one.
fn words(text: &str) -> impl Iterator<Item = (String, bool)> {
    let words = text.split(|c: char| c.is_whitespace() || ",;`'\"()[]".contains(c));
    words.filter(|it| !it.is_empty()).filter_map(|word| {
        let inside = project_in(word).and_then(|_| word.split_once('/'));
        let path = inside.map_or(word, |(_, path)| path);
        let mut parts = path.split(':');
        let path = parts.next()?.trim_start_matches("./");
        let path = path.trim_end_matches('.');
        let has_line = parts
            .next()
            .is_some_and(|it| it.starts_with(|c: char| c.is_ascii_digit()));
        Some((path.to_owned(), has_line || path.contains(['/', '.']))).filter(|it| !it.0.is_empty())
    })
}

/// The serious older defects that the discussion settled on (#9565).
///
/// They lie outside the required work, and so are filed. Each is one issue, under
/// its item's id. `known` are the earlier defects that the discussion was shown.
///
/// # Errors
/// A settlement of other claims, positions or an earlier defect that aren't
/// there, and a text that can't be redacted.
pub fn settled_to_file(
    settlement: &Settlement,
    sources: &Sources<'_>,
    known: &[Earlier],
) -> Result<Vec<Filing>, String> {
    let inventory = sources.inventory;
    if settlement.claims != RecordRef::of(inventory, &write(inventory)?) {
        return Err(format!("{} settles other claims", settlement.place));
    }
    let mut all = Vec::new();
    for item in &settlement.items {
        let Settled::File {
            severity: Some(severity),
        } = item.outcome
        else {
            continue;
        };
        let claims: Vec<_> = (item.claims.iter())
            .filter_map(|it| inventory.claim(&it.claim))
            .collect();
        let mut lines = vec![format!(
            "{} | settled as older and {} | not repaired here",
            item.id,
            grade(severity)
        )];
        lines.extend(shown(&item.evidence));
        if let Some(mut one) = filing(inventory, &claims, lines, false)? {
            one.private |= private_item(item, (settlement, sources), known)?;
            one.older.claim.id = item.id.to_string();
            let mut others = settlement.items.iter().filter(|it| it.id != item.id);
            one.shared = others.any(|it| it.claims.iter().any(|it| item.claims.contains(it)));
            all.push(one);
        }
    }
    Ok(all)
}

/// The project of what a review read: of a PR, or of a tree.
#[must_use]
pub fn project_read(revision: &Revision) -> Option<String> {
    project_in(&revision.of).or_else(|| project_of(&revision.of).map(str::to_owned))
}

/// The project that all the `claims` lie in. A place that names no tree lies in
/// the one project that the review read, if there is only one.
fn project_of_claims(inventory: &claims::Inventory, claims: &[&claims::Claim]) -> Option<String> {
    let read: Option<BTreeSet<String>> = inventory.revisions.iter().map(project_read).collect();
    let read = read?;
    let only = read.first().filter(|_| read.len() == 1);
    let mut all = BTreeSet::new();
    for claim in claims {
        let mut named: BTreeSet<String> = projects_in(&claim.at);
        if named.is_empty() {
            named.insert(only?.clone());
        }
        all.append(&mut named);
    }
    let own = all.pop_first()?;
    (all.is_empty() && read.contains(&own)).then_some(own)
}

/// What the judge of protocol 3 sent to be filed (#9553).
///
/// Before settlement, with `None`, this leaves out every claim held back. After
/// it, a claim held beside a kept one is filed only when settlement `released`
/// it. Claims that may be one defect, because the call for duplicates failed,
/// are one issue.
///
/// # Errors
/// Claims not sorted to the end, and a released claim that was not held back.
pub fn to_file(
    inventory: &claims::Inventory,
    released: Option<&[&ClaimRef]>,
) -> Result<Vec<Filing>, String> {
    let claims::Routed {
        kept,
        file: mut due,
        held,
        ..
    } = inventory.routed()?;
    let claims::Sorting::Ended { maybe_same, .. } = &inventory.sorting else {
        return Ok(Vec::new());
    };
    let linked = |one: &claims::Group, other: &claims::Group| {
        let heads = (&one.claims[0], &other.claims[0]);
        (maybe_same.iter()).any(|(a, b)| (a, b) == heads || (b, a) == heads)
    };
    if let Some(released) = released {
        let released: Vec<_> = (released.iter())
            .filter(|it| it.place == inventory.place)
            .map(|it| &it.claim)
            .collect();
        if let Some(other) = released
            .iter()
            .find(|id| !held.iter().any(|it| it.claims[0] == ***id))
        {
            return Err(format!("{other} was not held back"));
        }
        due.extend(held.into_iter().filter(|group| {
            released.contains(&&group.claims[0]) || !kept.iter().any(|it| linked(it, group))
        }));
    }
    let mut issues: Vec<Vec<&claims::Group>> = Vec::new();
    for group in due {
        let (with, apart): (Vec<_>, Vec<_>) =
            (issues.into_iter()).partition(|issue| issue.iter().any(|other| linked(other, group)));
        let mut one = with.concat();
        one.push(group);
        one.sort_by(|a, b| a.claims[0].cmp(&b.claims[0]));
        issues = apart;
        issues.push(one);
    }
    issues.sort_by(|a, b| a[0].claims[0].cmp(&b[0].claims[0]));
    (issues.iter())
        .filter_map(|issue| judged(inventory, issue).transpose())
        .collect()
}

/// The one issue of `groups`.
fn judged(
    inventory: &claims::Inventory,
    groups: &[&claims::Group],
) -> Result<Option<Filing>, String> {
    let ids = groups.iter().flat_map(|group| &group.claims);
    let all: Vec<_> = ids.filter_map(|id| inventory.claim(id)).collect();
    let lines = (groups.iter())
        .filter_map(|group| match &group.outcome {
            claims::Outcome::Decided { decision, fact } => {
                let (decision, reason) = decision.words();
                let id = &group.claims[0];
                Some(format!("{id} | {decision} | {reason} | {fact}"))
            }
            claims::Outcome::Unfiltered => None,
        })
        .collect();
    filing(inventory, &all, lines, groups.len() > 1)
}

/// The one issue of the claims `all`, with the `lines` of who decided on them.
/// They are `several` when nobody could tell whether they are one defect.
fn filing(
    inventory: &claims::Inventory,
    all: &[&claims::Claim],
    lines: Vec<String>,
    several: bool,
) -> Result<Option<Filing>, String> {
    let Some(first) = all.first() else {
        return Ok(None);
    };
    let texts: Vec<String> = (all.iter())
        .map(|claim| {
            let mut text = format!("{}\n\n{}", claim.at, claim.texts.join("\n\n"));
            if let Some(older) = &claim.older {
                let _ = write!(text, "\n\nOlder than the change: {older}");
            }
            text
        })
        .collect();
    let private = told_in_private(inventory, all.iter().map(|claim| &claim.id))
        || is_private(&lines.join("\n"), []);
    let (mut texts, line) = fitted(texts, lines)?;
    if several {
        let note = "Several reports follow. They may be one defect or several: the check for duplicates among them did not succeed.";
        texts.insert(0, note.to_owned());
    }
    Ok(Some(Filing {
        older: Older {
            round: u32::from(inventory.place.round),
            claim: Claim {
                id: first.id.to_string(),
                title: first.title.clone(),
                texts,
                from: Vec::new(),
            },
            line,
        },
        private,
        project: project_of_claims(inventory, all),
        shared: false,
        files: all.iter().flat_map(|claim| files(&claim.at)).collect(),
    }))
}

/// The `texts` and the `lines` of one issue, redacted and cut to its size.
fn fitted(mut texts: Vec<String>, mut lines: Vec<String>) -> Result<(Vec<String>, String), String> {
    // Redacted whole first: a cut could leave a piece of a secret that no
    // pattern knows.
    for text in texts.iter_mut().chain(&mut lines) {
        *text = redact_issue_text_outbound(text).map_err(|error| error.to_string())?;
    }
    if fit(texts.iter_mut().chain(&mut lines).collect()) {
        let note = "The reports are cut to fit an issue, where `…` stands at their end. The review's own record has them whole.";
        texts.insert(0, note.to_owned());
    }
    Ok((texts, lines.join("\n")))
}

/// Whether anything that `inventory` has on one of the `claims` is about security, or may
/// be, or came of something that is kept on this machine: their finders' words, and all
/// that the judge said of them, also of a claim that it joined to another and of what it
/// had decided before. Then nothing of them goes to a forge.
pub(crate) fn told_in_private<'a>(
    inventory: &claims::Inventory,
    claims: impl IntoIterator<Item = &'a ClaimId>,
) -> bool {
    let claims: BTreeSet<&ClaimId> = claims.into_iter().collect();
    let said = (inventory.claims.iter())
        .filter(|it| claims.contains(&it.id))
        .any(|it| it.kept || it.carried.iter().any(is_kept_private) || is_sensitive(it));
    let claims::Sorting::Ended { groups, same, .. } = &inventory.sorting else {
        return said;
    };
    said || (groups.iter())
        .filter(|group| group.claims.iter().any(|it| claims.contains(it)))
        .any(|group| is_sensitive(&group.outcome))
        || (same.iter())
            .filter(|it| claims.contains(&it.claim) || claims.contains(&it.of))
            .any(is_sensitive)
}

/// Whether `text`, what the `finders` said, is about security or may be. Then it
/// goes to no forge.
pub fn is_private<'a>(text: &str, finders: impl IntoIterator<Item = &'a FindingRef>) -> bool {
    let lowered = text.to_lowercase();
    triage_text_is_security_sensitive(text)
        || ATTACKS.iter().any(|word| lowered.contains(word))
        || (finders.into_iter()).any(|from| from.finder.as_str() == SECURITY)
}

/// The most bytes of the reports and the judge's lines in one issue, with what
/// separates them. The rest of its text has room beside them on both forges.
const TEXTS: usize = 60_000;
/// The most bytes around one of them: its end, its marks of code and the lines
/// between.
const AROUND: usize = 8;

/// Cut the longest of `parts` so that all fit one issue. Whether any was cut.
fn fit(parts: Vec<&mut String>) -> bool {
    fit_in(parts, TEXTS)
}

/// As [`fit`], for `room` bytes.
pub(crate) fn fit_in(parts: Vec<&mut String>, room: usize) -> bool {
    let size: usize = parts.iter().map(|part| part.len() + AROUND).sum();
    if size <= room {
        return false;
    }
    let most = (room / parts.len()).saturating_sub(AROUND);
    for part in parts {
        if part.len() > most {
            part.truncate(part.floor_char_boundary(most));
            part.push('…');
        }
    }
    true
}

/// What a report of a security matter says. One too many keeps an ordinary
/// report in the review's record, and one too few publishes a hole.
const ATTACKS: [&str; 24] = [
    "security",
    "attack",
    "exploit",
    "malicious",
    "hostile",
    "injection",
    "traversal",
    "cross-site",
    "xss",
    "csrf",
    "ssrf",
    "privilege",
    "unauthori",
    "unauthenticated",
    "password",
    "access token",
    "untrusted",
    "arbitrary code",
    "arbitrary command",
    "sandbox",
    "forge a",
    "forged",
    "impersonat",
    "another user",
];

/// The specialist whose every finding is about security.
pub(in crate::implement_epic) const SECURITY: &str = "epic-security";

/// The most characters of an issue's title, under the 255 both forges take.
const TITLE_LIMIT: usize = 200;

/// Every older defect the step's records send to be filed, by round, and why
/// each record that cannot be read tells none.
#[must_use]
pub fn older(files: &Files) -> (Vec<Older>, Vec<String>) {
    let mut found = Vec::new();
    let mut unread = Vec::new();
    let mut rounds: Vec<u32> = files
        .keys()
        .filter_map(|name| {
            name.strip_prefix("sort-")?
                .strip_suffix(".md")?
                .parse()
                .ok()
        })
        .collect();
    rounds.sort_unstable();
    for round in rounds {
        match read(files, round) {
            Ok(None) => {}
            Ok(Some(sorted)) => {
                let line = |id: &str| {
                    let verdict = sorted.verdicts.iter().flatten().find(|one| one.id == id);
                    verdict.map_or_default(Verdict::line)
                };
                found.extend(sorted.routed(Route::File).map(|claim| Older {
                    round,
                    claim: claim.clone(),
                    line: line(&claim.id),
                }));
            }
            Err(why) => unread.push(why),
        }
    }
    (found, unread)
}

/// `finder`'s file of round `round` as the triage and the check's list read it.
///
/// Of its new findings those that stay, each `blocking`, and a review with
/// none left `result: none`. A round whose record does not ask for sorting is
/// an earlier larch's, and its file reads as it is.
///
/// # Errors
/// As [`read`]: claims not sorted are never taken for none.
pub fn retained<'a>(
    files: &Files,
    round: u32,
    finder: &str,
    text: &'a str,
) -> Result<Cow<'a, str>, String> {
    if !inputs::asks_sorting(files, round) {
        return Ok(Cow::Borrowed(text));
    }
    let Some(sorted) = read(files, round)? else {
        return Ok(Cow::Borrowed(text));
    };
    let check = rounds::is_check(text);
    let mut kept = String::new();
    let (mut keeping, mut findings) = (true, 0);
    for line in text.lines() {
        if rounds::finding_heading(line).is_some() {
            let new = new_finding(line, check);
            keeping = new.is_none_or(|(number, _)| sorted.retains(finder, number));
            findings += u32::from(keeping);
            if let (true, Some((number, title))) = (keeping, new) {
                let ending = if check { " (new)" } else { "" };
                let _ = writeln!(kept, "## {number}. blocking: {title}{ending}");
                continue;
            }
        }
        if keeping {
            let _ = writeln!(kept, "{line}");
        }
    }
    if !check && findings == 0 && !kept.lines().any(|line| line.trim() == "result: none") {
        kept.push_str("result: none\n");
    }
    Ok(Cow::Owned(kept))
}

/// The merged new claims of round `round`, `None` for one whose record asks for
/// no sorting: an earlier larch's, whose findings each stay apart.
pub(crate) fn merged(files: &Files, round: u32) -> Option<Inventory> {
    inputs::asks_sorting(files, round).then(|| inventory(files, round))
}

/// Whether `text` alone has the form of a sorting file.
pub(crate) fn in_form(text: &str) -> bool {
    let mut lines = text.lines();
    let mut starts = |key| lines.next().is_some_and(|line| line.starts_with(key));
    starts("inputs: ") && starts("claims: ")
}

/// Whether the file `name` among `files` is what round `round`'s sorting made.
pub(crate) fn bears_out(files: &Files, round: u32, name: &str) -> bool {
    if name == file(round) {
        return read(files, round).is_ok_and(|sorted| sorted.is_some());
    }
    Batch::of_round(files, round).is_ok_and(|batch| {
        batch.is_some_and(|batch| {
            CALLS.into_iter().any(|call| batch.call_file(call) == name)
                && files
                    .get(name)
                    .is_some_and(|text| batch.read_call(name, text).is_ok())
        })
    })
}

#[cfg(test)]
mod tests;
