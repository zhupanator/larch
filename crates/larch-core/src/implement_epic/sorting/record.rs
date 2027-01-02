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
    epic_snapshot::{Carried, is_kept_private},
    grand_review::private_item,
    inputs::{self, Inputs, digest},
    panel_pins::Cli,
    reviewed::reviewer_file,
    rounds,
    table::{epic_mark, project_of},
};
use crate::{
    redact_issue_text_outbound,
    review_engine::{
        claims,
        localizing::{Audience, project_in, projects_in},
        posted::is_sensitive,
        record::{RecordRef, write},
        settled::{Settled, Settlement},
        settling::{Earlier, places},
        subject::{ClaimId, Evidence, FindingRef, Revision, check_evidence, filled},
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
    /// The line a filing in `project` carries, so that a run again knows it.
    #[must_use]
    pub fn marker(&self, (epic, project): (&str, &str), step: &str) -> String {
        format!(
            "<!-- implement-epic:sorted:{step}:round-{} {} in {} -->",
            self.round,
            self.claim.id,
            epic_mark(epic, project)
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

/// One issue that the voices of a protocol 3 review sent to be filed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Filing {
    pub older: Older,
    /// It is about security, or may be. Then it goes to no forge: it stays in
    /// the review's own record.
    pub private: bool,
    /// The one project that it lies in, `None` when that can't be told. Then it
    /// isn't filed.
    pub project: Option<String>,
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
    /// This filing with `words` in place of all that the review said, for `audience`.
    ///
    /// # Errors
    /// Blank words, no evidence, no project, and what is of another project or can't be read by all of its own. Words
    /// about security are never refused: they make the filing private.
    pub fn worded(&self, words: &Words, audience: Audience<'_>) -> Result<Self, String> {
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
        audience.admits(what, own, (&said, &words.evidence))?;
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

/// Whether the places `one` and `other` of two claims name the same file, as far as they can
/// be read.
#[must_use]
pub fn is_in_one_file(one: &str, other: &str) -> bool {
    is_shared(&named(one), &named(other))
}

/// A word of a text as the path that it can be.
struct Named {
    /// Where it is told.
    project: Option<String>,
    path: String,
    /// It looks like a path, or stands alone. One at the root can have a name like any word.
    is_sure: bool,
}

/// Whether two texts name a file that is the same. Where neither has a word with the form of
/// a path, nobody can tell, and any word that they share counts.
fn is_shared(one: &[Named], other: &[Named]) -> bool {
    let is_unread = !one
        .iter()
        .chain(other)
        .any(|it| it.path.contains(['/', '.']));
    one.iter().any(|a| {
        other.iter().any(|b| {
            a.path == b.path
                && (a.is_sure || b.is_sure || is_unread)
                && (a.project.is_none() || b.project.is_none() || a.project == b.project)
        })
    })
}

/// The words of `text`, each as the path in a tree that it can be.
///
/// A path can have any character, also those that mark a word. Without them, and cut at its
/// spaces, it has the same parts wherever it stands. But brackets can also stand between a
/// path and another word, so the text is read both ways.
fn named(text: &str) -> Vec<Named> {
    // A link names a path twice.
    let text = text.replace("](", ",");
    let whole = text.replace(|it: char| "\\`*_\"'<>()[]".contains(it), "");
    let apart = text.replace(|it: char| "`*\"'<>()[]".contains(it), " ");
    let mut all = Vec::new();
    for (text, is_apart) in [(whole, false), (apart, true)] {
        for part in text.split([',', ';']).map(str::trim) {
            let is_alone = !part.contains(char::is_whitespace);
            for word in part.split_whitespace() {
                let project = project_in(word);
                let inside = project.as_ref().and_then(|_| word.split_once('/'));
                let path = inside.map_or(word, |(_, path)| path);
                let (path, has_line) = without_line(path);
                let path = path.trim_start_matches("./").trim_end_matches([':', '.']);
                // What is left of a path that has such a character itself.
                let is_piece = is_apart && (path.starts_with('/') || path.ends_with('/'));
                if !path.is_empty() && !is_piece {
                    all.push(Named {
                        project,
                        path: path.to_owned(),
                        is_sure: is_alone || has_line || path.contains(['/', '.']),
                    });
                }
            }
        }
    }
    all
}

/// `path` without the line or the name in the file that it goes on with, and whether that
/// shows it to be a path. `#12` is an issue's number, and `://` is of an address.
fn without_line(path: &str) -> (&str, bool) {
    let marks = path.match_indices([':', '#']).find_map(|(at, mark)| {
        let next = path[at + 1..].chars().next()?;
        let is_line = if mark == ":" {
            next != '/'
        } else {
            next.is_alphabetic()
        };
        is_line.then_some((at, mark == "#" || next.is_ascii_digit()))
    });
    marks.map_or((path, false), |(at, is_sure)| (&path[..at], is_sure))
}

/// Whether a finding `at` a place, of which `said` tells, is on `item`, as far as its
/// words show: it names it, or lies in a file that the item names.
#[must_use]
pub fn is_on(item: &Carried, at: &str, said: &[&str]) -> bool {
    // An item's words can leave out which project they mean.
    let of_any = |text: &str| {
        named(text).into_iter().map(|it| Named {
            project: None,
            ..it
        })
    };
    let told: Vec<Named> = (item.what.facts().iter())
        .flat_map(|it| of_any(it))
        .collect();
    // A path can have any character, so it is looked for whole.
    (item.what.changed().iter()).any(|it| at.contains(it.as_str()))
        || at.contains(item.id.as_str())
        || said.iter().any(|it| it.contains(item.id.as_str()))
        || is_shared(&told, &of_any(at).collect::<Vec<_>>())
}

/// The older defects that the owner's contest showed to lie outside the required work.
///
/// They are filed, each as one issue under its item's id. `known` are the earlier
/// defects that the voices were shown.
///
/// # Errors
/// A settlement of other claims, an earlier defect that isn't there, and a text that
/// can't be redacted.
pub fn settled_to_file(
    settlement: &Settlement,
    inventory: &claims::Inventory,
    known: &[Earlier],
) -> Result<Vec<Filing>, String> {
    if settlement.claims != RecordRef::of(inventory, &write(inventory)?) {
        return Err(format!("{} settles other claims", settlement.place));
    }
    let mut all = Vec::new();
    for item in (settlement.items.iter()).filter(|it| it.outcome == Settled::File) {
        let claims: Vec<_> = (item.claims.iter())
            .filter_map(|it| inventory.claim(&it.claim))
            .collect();
        let mut lines = vec![format!("{} | older | not repaired here", item.id)];
        lines.extend(shown(&item.evidence));
        if let Some(mut one) = filing(inventory, &claims, lines)? {
            one.private |= private_item(item, (settlement, inventory), known)?;
            one.older.claim.id = item.id.to_string();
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

/// What the voices of a protocol 3 review sent to be filed.
///
/// # Errors
/// Claims not settled.
pub fn to_file(inventory: &claims::Inventory) -> Result<Vec<Filing>, String> {
    let mut all = Vec::new();
    for group in inventory.routed()?.file {
        let own: Vec<_> = (group.claims.iter())
            .filter_map(|id| inventory.claim(id))
            .collect();
        let line = format!("{} | older | {}", group.claims[0], group.outcome.last());
        all.extend(filing(inventory, &own, vec![line])?);
    }
    Ok(all)
}

/// The one issue of the claims `all`, with the `lines` of who decided on them.
fn filing(
    inventory: &claims::Inventory,
    all: &[&claims::Claim],
    lines: Vec<String>,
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
    let (texts, line) = fitted(texts, lines)?;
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

/// Whether nothing of `claims` may go to a forge, by what `inventory` has on any of them.
///
/// It is so when something is about security, or may be, or came of something that is kept
/// on this machine: their finders' words, and all that the voices said of them, also before
/// they changed their side, and why they took them for one defect.
pub fn told_in_private<'a>(
    inventory: &claims::Inventory,
    claims: impl IntoIterator<Item = &'a ClaimId>,
) -> bool {
    let claims: BTreeSet<&ClaimId> = claims.into_iter().collect();
    let said = (inventory.claims.iter())
        .filter(|it| claims.contains(&it.id))
        .any(|it| it.kept || it.carried.iter().any(is_kept_private) || is_sensitive(it));
    let claims::Sorting::Ended { groups, .. } = &inventory.sorting else {
        return said;
    };
    said || (groups.iter())
        .filter(|group| group.claims.iter().any(|it| claims.contains(it)))
        .any(|group| group.outcome.private || is_sensitive(&group.outcome))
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
