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
use crate::{OrderedJson, balanced_fence_line_indices, bounded_ascii_identifier, fence_marker};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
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

/// The most characters that [`bounded`] keeps at the beginning and at the end.
const BOUNDS: [usize; 2] = [400, 200];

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
    /// The projects that it is about, as they are read, or why none can be named.
    #[serde(default)]
    pub read_at: Answer<At>,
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
    /// Its lines say nothing: see [`Item::is_layout`].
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
#[serde(try_from = "Value")]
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
    /// Whether it only gives the text its form: a rule, a bare tag, or the line
    /// that opens or closes a fence. A heading says something, and so does all
    /// within a fence.
    pub is_layout: bool,
}

/// All that a ledger has to account for.
#[derive(Clone, Debug)]
pub struct Inventory<'a> {
    snapshot: String,
    read_at: BTreeSet<At>,
    items: Vec<Item<'a>>,
    places: BTreeMap<String, usize>,
    /// Each criterion with the places of its items.
    criteria: Vec<(String, Vec<usize>)>,
}

impl<'a> Inventory<'a> {
    /// That of `sources`, each its name, its title and its body, of the snapshot
    /// `snapshot`, whose projects are `read_at`.
    pub fn new(
        snapshot: &str,
        read_at: impl IntoIterator<Item = At>,
        sources: impl IntoIterator<Item = (impl fmt::Display, &'a str, &'a str)>,
    ) -> Self {
        let mut items = Vec::new();
        for (name, title, body) in sources {
            let title = Item {
                id: format!("{name}:title"),
                text: title,
                is_layout: is_bare(title),
            };
            let lines: Vec<&str> = body.lines().collect();
            let layout = layout(&lines);
            let lines = (1..).zip(lines).zip(layout);
            let lines = lines.map(|((line, text), is_layout)| Item {
                id: format!("{name}:body:{line}"),
                text,
                is_layout,
            });
            let all = std::iter::once(title).chain(lines);
            items.extend(all.filter(|it| !it.text.trim().is_empty()));
        }
        let places = items.iter().enumerate();
        Self {
            snapshot: snapshot.to_owned(),
            read_at: read_at.into_iter().collect(),
            places: places.map(|(at, item)| (item.id.clone(), at)).collect(),
            items,
            criteria: Vec::new(),
        }
    }

    /// Demand an obligation from one of the items that `is_of` takes: they are the
    /// criterion `name`.
    pub fn demand(&mut self, name: &str, is_of: impl Fn(&str) -> bool) {
        let items = self.items.iter().enumerate();
        let own = items.filter(|(_, item)| is_of(&item.id)).map(|(at, _)| at);
        self.criteria.push((name.to_owned(), own.collect()));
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

/// Which of `lines` only give their text its form.
fn layout(lines: &[&str]) -> Vec<bool> {
    let fenced = balanced_fence_line_indices(lines);
    // It may name the language of what follows, and says no more.
    let opens = |at: usize, line: &str| {
        fenced.contains(&(at + 1))
            && fence_marker(line.trim()).is_some_and(|(mark, _, language)| {
                !language.contains(mark) && language.split_whitespace().count() <= 1
            })
    };
    let lines = lines.iter().enumerate();
    lines
        .map(|(at, line)| !fenced.contains(&at) && (is_bare(line) || opens(at, line)))
        .collect()
}

/// The tags that say nothing by themselves.
const BARE_TAGS: [&str; 16] = [
    "br",
    "details",
    "details open",
    "div",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "summary",
    "table",
    "tbody",
    "td",
    "th",
    "tr",
    "ul",
];

/// Whether `text` has nothing but signs and bare tags.
fn is_bare(text: &str) -> bool {
    let is_mute = |text: &str| !text.contains(char::is_alphanumeric);
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('<') {
        let Some((tag, left)) = after.split_once('>') else {
            break;
        };
        let tag = tag.trim_matches(['/', ' ']).to_ascii_lowercase();
        if !is_mute(before) || !(is_mute(&tag) || BARE_TAGS.contains(&tag.as_str())) {
            return false;
        }
        rest = left;
    }
    is_mute(rest)
}

/// `text` as a short line that can be printed, whoever wrote it. What is cut is
/// its middle: a refusal names the record first, and its fault can stand last.
#[must_use]
pub fn bounded(text: &str) -> String {
    let is_shown = |one: char| {
        one.is_alphanumeric() || one.is_ascii_graphic() || matches!(one, ' ' | '…' | '—')
    };
    let all: Vec<char> = text
        .chars()
        .map(|one| if is_shown(one) { one } else { '?' })
        .collect();
    let [first, last] = BOUNDS;
    if all.len() <= first + last {
        return all.into_iter().collect();
    }
    let start = all[..first].iter();
    let end = all[all.len() - last..].iter();
    start.chain(&[' ', '…', ' ']).chain(end).collect()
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
    /// The first of those that `coverage` counts, or of the criteria refused.
    pub first: Vec<String>,
    /// What a reader of JSON said of its form.
    pub detail: Option<String>,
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

    fn form(constraint: &'static str, entry: Option<&str>, detail: &impl fmt::Display) -> Self {
        Self {
            entry: entry.map(str::to_owned),
            detail: Some(detail.to_string()),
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
        if let Some(detail) = &self.detail {
            write!(f, " detail={}", bounded(detail))?;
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
        if !is_requirement(&self.requirement) {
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
        let read_at = self.read_at.all();
        let distinct: BTreeSet<&At> = read_at.iter().collect();
        let known = read_at.iter().all(|at| inventory.read_at.contains(at));
        if distinct.len() != read_at.len() || !known || self.read_at.check("").is_err() {
            return refuse("revision");
        }
        let answers = [&self.code_evidence, &self.test_evidence];
        let has_reason = !self.reason.is_empty();
        let examined = !read_at.is_empty();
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

/// Whatever reads a ledger refuses a wrong form by the record that has it.
impl TryFrom<Value> for Ledger {
    type Error = Violation;

    fn try_from(value: Value) -> Result<Self, Violation> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Form {
            version: u8,
            snapshot_sha256: String,
            coverage: Vec<Value>,
            obligations: Vec<Value>,
        }
        if value.get("version") != Some(&Value::from(VERSION)) {
            return Err(Violation::of("version"));
        }
        let form: Form =
            serde_json::from_value(value).map_err(|why| Violation::form("shape", None, &why))?;
        Ok(Self {
            version: form.version,
            snapshot_sha256: form.snapshot_sha256,
            coverage: records("coverage", "items", form.coverage)?,
            obligations: records("obligations", "id", form.obligations)?,
        })
    }
}

/// Those of the list `name`, each named by its `key`, or by its place without one.
fn records<T: DeserializeOwned>(
    name: &str,
    key: &str,
    all: Vec<Value>,
) -> Result<Vec<T>, Violation> {
    let read = |(at, value): (usize, Value)| {
        let own = value.get(key).and_then(Value::as_str);
        let entry = own.map_or_else(|| format!("{name}[{at}]"), str::to_owned);
        serde_json::from_value(value).map_err(|why| Violation::form("shape", Some(&entry), &why))
    };
    all.into_iter().enumerate().map(read).collect()
}

impl Ledger {
    /// The ledger that `text` has, not yet checked against any sources.
    ///
    /// # Errors
    /// `json` when it is none or has a key twice, `version`, or `shape` with the
    /// record that has the wrong form.
    pub fn parse(text: &str) -> Result<Self, Violation> {
        let unread = |why: &dyn fmt::Display| Violation::form("json", None, &why.to_string());
        OrderedJson::parse_unique(text).map_err(|why| unread(&why))?;
        let value: Value = serde_json::from_str(text).map_err(|why| unread(&why))?;
        Self::try_from(value)
    }

    /// Refuse a ledger that doesn't account for every item of `inventory` once,
    /// leaves a criterion without an obligation, or says of an obligation what its
    /// evidence doesn't bear.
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
        let mut demanding = BTreeSet::new();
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
                if formatting && !item.is_layout {
                    return Err(Violation::at("excluded-as-formatting", &item.id));
                }
                if !named.is_empty() {
                    demanding.insert(at);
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
        let criteria = inventory.criteria.iter();
        let free = criteria.filter(|(_, items)| !items.iter().any(|at| demanding.contains(at)));
        let first: Vec<String> = free.take(NAMED).map(|it| it.0.clone()).collect();
        if !first.is_empty() {
            return Err(Violation {
                first,
                ..Violation::of("criterion-without-obligation")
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

/// Whether an [`Entry`] can hold `text` as its requirement.
pub(crate) fn is_requirement(text: &str) -> bool {
    is_line(text, LONGEST)
}

fn is_line(text: &str, longest: usize) -> bool {
    is_text(text) && text.len() <= longest && !text.contains('\n') && text.trim() == text
}
