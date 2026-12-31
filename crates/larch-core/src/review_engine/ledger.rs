//! The ledger of a review of a whole epic (#9710): every line of its sources,
//! what it demands, and what shows that the demand is met.
//!
//! The program makes the [`Inventory`]: one item for each title and each line
//! that isn't blank, by its place in its source. Somebody judges which
//! obligations each item gives, or why it gives none. [`Ledger::check`] is the
//! one check of that, for the final review and for `/audit-epic`. It gets the
//! sources from its caller and knows no epic, forge or session.

#[cfg(test)]
pub(crate) mod tests;

use super::subject::filled;
use crate::bounded_ascii_identifier;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    ops::RangeInclusive,
};

/// The version of the form of a [`Ledger`].
pub const VERSION: u8 = 2;

/// The most obligations, and the most records of items, in one ledger.
pub const MOST: usize = 20_000;

/// The most pieces of evidence of one kind for one obligation.
const MOST_EVIDENCE: usize = 256;

/// The longest text of a requirement or a reason, in bytes.
const LONGEST: usize = 8 * 1024;

/// How many names a refusal gives.
const NAMED: usize = 10;

/// What somebody looked for.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Answer<T> {
    /// Nobody has answered yet.
    #[default]
    Open,
    Found(Vec<T>),
    /// There is none, for this reason.
    None(String),
}

impl<T> Answer<T> {
    /// What was found.
    #[must_use]
    pub fn all(&self) -> &[T] {
        match self {
            Self::Found(all) => all,
            Self::Open | Self::None(_) => &[],
        }
    }

    const fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }

    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        match self {
            Self::Open => Err(format!("{what} is not answered")),
            Self::Found(all) if all.is_empty() => Err(format!(
                "{what} is an empty list: write `none` with the reason"
            )),
            Self::Found(_) => Ok(()),
            Self::None(why) => filled(what, "reason for none", why),
        }
    }
}

/// What became of an obligation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Satisfied,
    /// Something of it is missing. It is a finding, and hides nothing.
    Gap,
    NotApplicable,
    /// It couldn't be examined, so the whole examination is not complete.
    Blocked,
}

/// A project as it is read.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct At {
    pub project: String,
    /// The full commit.
    pub revision: String,
}

/// One obligation and what was found of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Its name, the same as long as it means the same.
    pub id: String,
    /// What is demanded, in one line.
    pub requirement: String,
    pub status: Status,
    /// Where its evidence is read.
    #[serde(default)]
    pub read_at: Vec<At>,
    #[serde(default)]
    pub code_evidence: Answer<String>,
    /// `none` with the reason says that no test applies or that one is missing.
    #[serde(default)]
    pub test_evidence: Answer<String>,
    #[serde(default)]
    pub reason: String,
}

/// Why lines give no obligation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A heading, a rule, a fence or a bare tag: see [`is_layout`].
    Formatting,
    /// It explains, or repeats what another line demands.
    Context,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Excluded {
    pub kind: Kind,
    pub reason: String,
}

/// What one item, or several that follow each other, give: obligations, or none.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Covered {
    /// `<source>:title`, `<source>:body:<n>` or `<source>:body:<n>-<m>`. The
    /// lines of a body are counted from 1, blank ones too, and the first and
    /// the last one named are not blank.
    pub items: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded: Option<Excluded>,
}

/// Every item of the sources, and every obligation that they give.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    pub version: u8,
    /// Of the snapshot whose sources it accounts for. No correction changes it.
    pub snapshot_sha256: String,
    /// One record for each item.
    pub coverage: Vec<Covered>,
    pub obligations: Vec<Entry>,
}

/// One title, or one line that isn't blank.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item<'a> {
    /// `<source>:title` or `<source>:body:<n>`.
    pub id: String,
    pub text: &'a str,
}

/// All that a ledger has to account for.
#[derive(Clone, Debug)]
pub struct Inventory<'a> {
    snapshot: String,
    read_at: BTreeSet<At>,
    items: Vec<Item<'a>>,
    places: BTreeMap<String, usize>,
}

impl<'a> Inventory<'a> {
    /// That of `sources`, each its name, its title and its body, of the snapshot
    /// `snapshot`, whose projects are `read_at`.
    pub fn new(
        snapshot: &str,
        read_at: impl IntoIterator<Item = At>,
        sources: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> Self {
        let mut items = Vec::new();
        for (name, title, body) in sources {
            let title = (format!("{name}:title"), title);
            let lines = (1..).zip(body.lines());
            let lines = lines.map(|(line, text)| (format!("{name}:body:{line}"), text));
            let all = std::iter::once(title).chain(lines);
            let all = all.filter(|(_, text)| !text.trim().is_empty());
            items.extend(all.map(|(id, text)| Item { id, text }));
        }
        let places = items.iter().enumerate();
        Self {
            snapshot: snapshot.to_owned(),
            read_at: read_at.into_iter().collect(),
            places: places.map(|(at, item)| (item.id.clone(), at)).collect(),
            items,
        }
    }

    #[must_use]
    pub fn items(&self) -> &[Item<'a>] {
        &self.items
    }

    /// Where the items that `name` names stand in [`Self::items`].
    fn find(&self, name: &str) -> Option<RangeInclusive<usize>> {
        if let Some(at) = self.places.get(name) {
            return Some(*at..=*at);
        }
        let (source, lines) = name.rsplit_once(":body:")?;
        let (first, last) = lines.split_once('-')?;
        let place = |line: &str| self.places.get(&format!("{source}:body:{line}")).copied();
        let (first, last) = (place(first)?, place(last)?);
        (first < last).then_some(first..=last)
    }
}

/// Whether `text` only gives a document its form: it says nothing outside a tag
/// or a comment, or is a heading or a fence.
#[must_use]
pub fn is_layout(text: &str) -> bool {
    let text = text.trim();
    let level = text.bytes().take_while(|byte| *byte == b'#').count();
    let heading = (1..=6).contains(&level) && text[level..].starts_with([' ', '\t']);
    if heading || text.starts_with("```") || text.starts_with("~~~") {
        return true;
    }
    let mut is_inside = false;
    let speaks = text.chars().any(|one| {
        match one {
            '<' => is_inside = true,
            '>' => is_inside = false,
            _ => return !is_inside && one.is_alphanumeric(),
        }
        false
    });
    !speaks && !is_inside
}

/// How a ledger's obligations stand.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    pub total: usize,
    pub satisfied: usize,
    pub gaps: usize,
    pub not_applicable: usize,
    pub blocked: usize,
    /// Those that no test shows, among the gaps.
    pub untested: usize,
}

impl Summary {
    /// Whether everything was examined. A gap is a finding of it.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.blocked == 0
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} satisfied={} gap={} untested={} not-applicable={} blocked={}",
            self.total, self.satisfied, self.gaps, self.untested, self.not_applicable, self.blocked
        )
    }
}

/// The first condition that a ledger doesn't meet.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Violation {
    /// The condition's lasting name.
    pub constraint: &'static str,
    /// The obligation, or the items of a record, that is refused.
    pub entry: Option<String>,
    /// How many items have no record, and how many names are of no item.
    pub coverage: Option<(usize, usize)>,
    /// The first of those that `coverage` counts.
    pub first: Vec<String>,
}

impl Violation {
    pub(crate) fn of(constraint: &'static str) -> Self {
        Self {
            constraint,
            ..Self::default()
        }
    }

    fn at(constraint: &'static str, entry: &str) -> Self {
        Self {
            entry: Some(entry.to_owned()),
            ..Self::of(constraint)
        }
    }
}

/// One bounded line, without any character that a log could mistake.
impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let printed = |name: &str| -> String {
            let kept = name.chars().filter(char::is_ascii_graphic);
            kept.take(128).collect()
        };
        write!(f, "ledger-violation constraint={}", self.constraint)?;
        if let Some(entry) = &self.entry {
            write!(f, " entry={}", printed(entry))?;
        }
        if let Some((uncovered, unknown)) = self.coverage {
            write!(f, " uncovered={uncovered} unknown={unknown}")?;
        }
        if !self.first.is_empty() {
            let first: Vec<String> = self.first.iter().map(|it| printed(it)).collect();
            write!(f, " first={}", first.join(","))?;
        }
        Ok(())
    }
}

impl Entry {
    fn check(&self, inventory: &Inventory<'_>) -> Result<(), Violation> {
        let refuse = |constraint| Err(Violation::at(constraint, &self.id));
        if !bounded_ascii_identifier(&self.id, true) {
            return refuse("malformed-entry-id");
        }
        if !is_line(&self.requirement, LONGEST) {
            return refuse("requirement-line");
        }
        if !is_evidence(&self.code_evidence) {
            return refuse("code-evidence");
        }
        if !is_evidence(&self.test_evidence) {
            return refuse("test-evidence");
        }
        if !self.reason.is_empty() && !is_text(&self.reason) {
            return refuse("reason-shape");
        }
        let distinct: BTreeSet<&At> = self.read_at.iter().collect();
        let known = self.read_at.iter().all(|at| inventory.read_at.contains(at));
        if distinct.len() != self.read_at.len() || !known {
            return refuse("revision");
        }
        let answers = [&self.code_evidence, &self.test_evidence];
        let has_reason = !self.reason.is_empty();
        let examined = !self.read_at.is_empty();
        let unread = answers.iter().all(|it| it.is_open());
        let (holds, constraint) = match self.status {
            Status::Satisfied => (
                examined && !has_reason && answers.iter().all(|it| !it.all().is_empty()),
                "satisfied-evidence",
            ),
            Status::Gap => (
                examined && has_reason && !answers.iter().any(|it| it.is_open()),
                "gap-evidence",
            ),
            Status::NotApplicable => (has_reason && unread, "not-applicable-shape"),
            Status::Blocked => (has_reason && unread, "blocked-shape"),
        };
        if holds { Ok(()) } else { refuse(constraint) }
    }
}

impl Ledger {
    /// Refuse a ledger that doesn't account for every item of `inventory` once,
    /// or says of an obligation what its evidence doesn't bear.
    ///
    /// # Errors
    /// The first condition that isn't met.
    pub fn check(&self, inventory: &Inventory<'_>) -> Result<Summary, Violation> {
        if self.version != VERSION {
            return Err(Violation::of("version"));
        }
        if self.snapshot_sha256 != inventory.snapshot {
            return Err(Violation::of("snapshot-binding"));
        }
        if self.obligations.is_empty() {
            return Err(Violation::of("empty-entries"));
        }
        if self.obligations.len().max(self.coverage.len()) > MOST {
            return Err(Violation::of("too-many-entries"));
        }
        let mut ids = BTreeSet::new();
        for entry in &self.obligations {
            entry.check(inventory)?;
            if !ids.insert(entry.id.as_str()) {
                return Err(Violation::at("duplicate-entry-id", &entry.id));
            }
        }
        let mut accounted = BTreeSet::new();
        let mut unknown = BTreeSet::new();
        let mut supported = BTreeSet::new();
        for record in &self.coverage {
            let refuse = |constraint| Err(Violation::at(constraint, &record.items));
            let named: BTreeSet<&str> = record.obligations.iter().map(String::as_str).collect();
            let has_reason = |it: &Excluded| is_text(&it.reason);
            let is_distinct = named.len() == record.obligations.len();
            // Obligations or a reason for none, and not both.
            let has_form = named.is_empty() == record.excluded.is_some()
                && is_distinct
                && record.excluded.as_ref().is_none_or(has_reason);
            if !has_form {
                return refuse("coverage-record");
            }
            let lost: Vec<String> = named.difference(&ids).map(|it| (*it).to_owned()).collect();
            if !lost.is_empty() {
                return Err(Violation {
                    first: lost.into_iter().take(NAMED).collect(),
                    ..Violation::at("unknown-obligation", &record.items)
                });
            }
            let Some(places) = inventory.find(&record.items) else {
                unknown.insert(record.items.as_str());
                continue;
            };
            let formatting = record.excluded.as_ref().map(|it| it.kind) == Some(Kind::Formatting);
            for at in places {
                let item = &inventory.items[at];
                if !accounted.insert(at) {
                    return Err(Violation::at("duplicate-source-item", &item.id));
                }
                if formatting && !is_layout(item.text) {
                    return Err(Violation::at("excluded-as-formatting", &item.id));
                }
            }
            supported.extend(named);
        }
        let uncovered = inventory.items.len() - accounted.len();
        if uncovered != 0 || !unknown.is_empty() {
            let items = inventory.items.iter().enumerate();
            let left = items.filter(|(at, _)| !accounted.contains(at));
            let left = left.map(|(_, item)| item.id.as_str());
            return Err(Violation {
                coverage: Some((uncovered, unknown.len())),
                first: unknown
                    .iter()
                    .copied()
                    .chain(left)
                    .take(NAMED)
                    .map(str::to_owned)
                    .collect(),
                ..Violation::of("coverage")
            });
        }
        if let Some(id) = ids.difference(&supported).next() {
            return Err(Violation::at("obligation-without-source", id));
        }
        Ok(self.summary())
    }

    /// How its obligations stand.
    #[must_use]
    pub fn summary(&self) -> Summary {
        let mut summary = Summary {
            total: self.obligations.len(),
            ..Summary::default()
        };
        for entry in &self.obligations {
            match entry.status {
                Status::Satisfied => summary.satisfied += 1,
                Status::Gap => summary.gaps += 1,
                Status::NotApplicable => summary.not_applicable += 1,
                Status::Blocked => summary.blocked += 1,
            }
            if matches!(entry.test_evidence, Answer::None(_)) {
                summary.untested += 1;
            }
        }
        summary
    }

    /// The items of `inventory` that each obligation comes from. Of a checked
    /// ledger, every obligation has some.
    #[must_use]
    pub fn sources<'l, 'i>(
        &'l self,
        inventory: &'i Inventory<'_>,
    ) -> BTreeMap<&'l str, Vec<&'i str>> {
        let mut all: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for record in &self.coverage {
            let places = inventory.find(&record.items).into_iter().flatten();
            let items: Vec<&str> = places.map(|at| inventory.items[at].id.as_str()).collect();
            for id in &record.obligations {
                all.entry(id).or_default().extend(&items);
            }
        }
        all
    }
}

fn is_evidence(answer: &Answer<String>) -> bool {
    match answer {
        Answer::Open => true,
        Answer::Found(all) => {
            (1..=MOST_EVIDENCE).contains(&all.len())
                && all.iter().all(|one| is_line(one, LONGEST / 2))
        }
        Answer::None(why) => is_text(why),
    }
}

/// Whether `text` says something, and has nothing that a reader can't see.
fn is_text(text: &str) -> bool {
    let hidden = |one: char| one.is_control() && !matches!(one, '\n' | '\t');
    !text.trim().is_empty() && text.len() <= LONGEST && !text.contains(hidden)
}

fn is_line(text: &str, longest: usize) -> bool {
    is_text(text) && text.len() <= longest && !text.contains('\n') && text.trim() == text
}
