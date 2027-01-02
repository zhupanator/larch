//! What a review of a whole epic reads (#9562), fixed at the start of a cycle.
//!
//! It is the commit of each target branch, the epic's requirements as their
//! issues say them, what the epic landed, and what its children's reviews hand
//! on.
//!
//! A [`Snapshot`] is one record, and the digest of its text is its id. It says
//! by name what couldn't be read: a review on such a one is never complete.
//! [`map`] holds what the requirements, interfaces and paths have to do with
//! each other. This module reads no session and no forge. Its caller does, and
//! gives it what it read.

pub mod map;

#[cfg(test)]
mod tests;

use super::{
    deciding,
    forge::{Comment, ForgeKind},
    going_on::Harm,
    grand_review::{Findings, Reference},
    landed::{
        FileChange, LEFT_ALONE, LEFT_CAPPED, LEFT_DISPUTED, LEFT_REMAINDER, LEFT_TARGET,
        LEFT_UNREAD, Landed, LandedGit, Landing, Sure, identity, patch_of,
    },
    relocation::rename_project,
    repair_children::repaired_before,
    staging::{comments_text, issues_named},
    sync::{PLAN_CHANGED, SIGNATURE},
    table::{StateTable, Step},
};
use crate::{
    design::events_from_comment_bodies,
    gitlab::GitLabHost,
    review_engine::{
        examined::NONE,
        ledger::Inventory,
        left::{self, Cause, Gap, LastRepair, Left, Open},
        localizing::{MARK, as_name},
        record::Record,
        settled::Settled,
        settling::evidence,
        subject::{
            Commit, Digest, Evidence, ItemId, Obligation, Place, Revision, Unit, distinct, filled,
        },
    },
    text::balanced_fence_line_indices,
};
use map::Interface;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::LazyLock,
};

/// The folder name of the frozen tree of `branch` of `project`.
///
/// It is made by [`as_name`], so no two trees share a name.
#[must_use]
pub fn tree_name(project: &str, branch: &str) -> String {
    as_name(&format!("{project}@{branch}"))
}

/// A path in a frozen tree: `<tree>/<path>`, as it lies beneath the folder of
/// the trees.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct TreePath(String);

impl TreePath {
    /// # Errors
    /// Refuses a text that names no path within a tree.
    pub fn new(text: &str) -> Result<Self, String> {
        let bad = |part: &str| matches!(part, "" | "." | "..");
        match text.split_once('/') {
            Some((tree, path)) if tree.contains('@') && !path.split('/').any(bad) => {
                Ok(Self(text.to_owned()))
            }
            _ => Err(format!("`{text}` is no `<tree>/<path>`")),
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name of its tree.
    #[must_use]
    pub fn tree(&self) -> &str {
        self.0.split_once('/').map_or("", |(tree, _)| tree)
    }
}

impl TryFrom<String> for TreePath {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Self::new(&text)
    }
}

impl From<TreePath> for String {
    fn from(path: TreePath) -> Self {
        path.0
    }
}

impl fmt::Display for TreePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a target branch stood before the epic, or at the last snapshot, and
/// where it is read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pinned {
    pub project: String,
    pub branch: String,
    pub start: Commit,
    pub head: Commit,
}

impl Pinned {
    #[must_use]
    pub fn tree(&self) -> String {
        tree_name(&self.project, &self.branch)
    }

    /// As the review engine names what is read.
    #[must_use]
    pub fn revision(&self) -> Revision {
        Revision {
            of: self.tree(),
            base: self.start.clone(),
            head: self.head.clone(),
        }
    }
}

/// Why an issue is read.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Epic,
    /// One of its direct children, or the issue of one of its steps.
    Child,
    /// A child that an earlier cycle read, with the same text: its criteria are
    /// not asked again.
    Earlier,
    /// Another epic that one of the first two names.
    Control,
    /// Any other issue that one of them names.
    Reference,
}

/// One issue as it was when the requirements were frozen.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub role: Role,
    /// Its project and number, as the forge writes them.
    pub reference: String,
    pub url: String,
    pub title: String,
    /// Its text as written, without the blocks that larch keeps in an epic's.
    /// The lines that a criterion names are counted in it from 1.
    pub body: String,
    /// Its comments of accounts that can write to its project, the oldest first, without
    /// those that larch wrote: an operator can decide there what the text doesn't say. None
    /// in a snapshot of an older build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
    /// Whether an earlier cycle's map accounts for this text. A child's role says it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_settled: bool,
    /// Of the title and the body, and of the comments where there are any.
    pub digest: Digest,
}

impl Source {
    /// The name of the file with its text.
    #[must_use]
    pub fn file(&self) -> String {
        format!("{}.md", file_name(&self.reference))
    }

    #[must_use]
    pub fn new(role: Role, reference: &str, url: &str, title: &str, body: String) -> Self {
        Self {
            role,
            reference: reference.to_owned(),
            url: url.to_owned(),
            digest: Self::digest_of(title, &body, ""),
            title: title.to_owned(),
            body,
            comments: Vec::new(),
            is_settled: false,
        }
    }

    /// The same with those of its `comments` that count.
    #[must_use]
    pub fn commented(mut self, comments: Vec<Comment>) -> Self {
        let counts = |it: &Comment| it.trusted && !is_larchs(it);
        self.comments = comments.into_iter().filter(counts).collect();
        self.digest = Self::digest_of(&self.title, &self.body, &self.said());
        self
    }

    /// Its comments as a reader has them below its text.
    #[must_use]
    pub fn said(&self) -> String {
        comments_text(self.comments.iter())
    }

    fn digest_of(title: &str, body: &str, comments: &str) -> Digest {
        Digest::of(&format!("{title}\n{body}{comments}"))
    }
}

/// Whether larch wrote `comment`.
///
/// Its records of a run, of a round and of its findings have a mark as their first or last
/// line, and its notes on the plan and on a step say whose they are. None of them is a
/// requirement, and a reviewer may not see them. The questions and answers of a
/// clarification are kept: an operator decided there.
#[must_use]
pub fn is_larchs(comment: &Comment) -> bool {
    if !events_from_comment_bodies([&comment.body]).is_empty() {
        return false;
    }
    let body = comment.body.trim_start_matches('\u{feff}').trim();
    let ends = [body.lines().next(), body.lines().next_back()];
    let mut ends = ends.into_iter().flatten();
    body.starts_with("<!-- larch:")
        || ends.any(|line| line.starts_with("<!-- implement-epic:"))
        || body.starts_with(PLAN_CHANGED.trim_end())
        || body.ends_with(SIGNATURE)
}

/// How many sources each listing gave: a source that is lost later shows.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Collected {
    pub children: usize,
    /// Those that the epic and its children name, but for the ones left out.
    pub named: usize,
}

/// An issue that is named and not read, and why it is no source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    pub reference: String,
    pub why: String,
}

/// One criterion that the epic must meet: of its end, or of one child.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    /// `<reference>:exit:<n>`, `<reference>:acceptance:<n>`, or
    /// `<reference>:whole` for an issue that lists none.
    pub id: String,
    /// The reference of its source.
    pub source: String,
    /// Its first and its last line in the source's body.
    pub lines: [usize; 2],
    pub digest: Digest,
}

impl Criterion {
    /// Whether it stands for an issue that lists none.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.id.strip_prefix(self.source.as_str()) == Some(":whole")
    }

    /// Whether `item`, as an inventory names it, is one of its lines, or the title
    /// of an issue that lists no criteria.
    fn has(&self, item: &str) -> bool {
        let place = item.strip_prefix(self.source.as_str());
        let line = place.and_then(|it| it.strip_prefix(":body:"));
        let [first, last] = self.lines;
        line.and_then(|it| it.parse().ok())
            .is_some_and(|line: usize| (first..=last).contains(&line))
            || place == Some(":title") && self.is_whole()
    }

    /// Demand an obligation for it from every ledger of `inventory`.
    pub fn demand(&self, inventory: &mut Inventory<'_>) {
        inventory.demand(&self.id, |item| self.has(item));
    }
}

/// The items of the lists beneath the headings that `wanted` takes, each with
/// its first and last line, counted from 1.
pub(super) fn items(body: &str, wanted: impl Fn(&str) -> bool) -> Vec<([usize; 2], String)> {
    let lines: Vec<&str> = body.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    // The level of the wanted heading that the line is beneath.
    let mut within: Option<usize> = None;
    let mut margin: Option<usize> = None;
    let mut found: Vec<([usize; 2], Vec<&str>)> = Vec::new();
    let mut open = false;
    let mut blank = false;
    for (at, line) in lines.iter().enumerate() {
        let level = line.bytes().take_while(|byte| *byte == b'#').count();
        let heading = (1..=6).contains(&level) && line[level..].starts_with([' ', '\t']);
        if heading && !fenced.contains(&at) {
            if within.is_none_or(|outer| level <= outer) {
                let name = line[level..].trim().trim_end_matches('#').trim();
                within = wanted(&name.to_lowercase()).then_some(level);
            }
            (margin, open, blank) = (None, false, false);
            continue;
        }
        if within.is_none() {
            continue;
        }
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if !fenced.contains(&at)
            && is_item(line.trim_start())
            && margin.is_none_or(|it| indent <= it)
        {
            margin = Some(indent);
            found.push(([at + 1, at + 1], vec![line]));
            open = true;
        } else if open && blank && margin.is_some_and(|it| indent <= it) && !fenced.contains(&at) {
            // Prose after the list: another one can follow, wherever it stands.
            (margin, open) = (None, false);
        } else if open && let Some((span, text)) = found.last_mut() {
            text.extend(&lines[span[1]..=at]);
            span[1] = at + 1;
        }
        blank = false;
    }
    found
        .into_iter()
        .map(|(span, text)| (span, text.join("\n")))
        .collect()
}

/// Whether a line begins an item of a list.
fn is_item(line: &str) -> bool {
    unmarked(line).is_some()
}

/// What an item of a list says after its mark, when `line` begins one.
fn unmarked(line: &str) -> Option<&str> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let rest = if digits > 0 {
        line[digits..].strip_prefix(['.', ')'])
    } else {
        line.strip_prefix(['-', '*', '+'])
    };
    rest.filter(|rest| rest.starts_with([' ', '\t']) && !rest.trim().is_empty())
}

/// The numbered inventory of what the epic and its children demand.
///
/// They are the items beneath the epic's heading on its exit and beneath each
/// child's on its acceptance. An issue that lists none is one criterion as a
/// whole, so none is left out unseen.
#[must_use]
pub fn criteria(sources: &[Source]) -> Vec<Criterion> {
    let mut all = Vec::new();
    for source in sources {
        let (kind, heading) = match source.role {
            Role::Epic => ("exit", "exit"),
            Role::Child => ("acceptance", "acceptance"),
            Role::Earlier | Role::Control | Role::Reference => continue,
        };
        let first = |name: &str| name.split(|c: char| !c.is_alphanumeric()).next() == Some(heading);
        let mut found = items(&source.body, first);
        if found.is_empty() && source.role == Role::Epic {
            found = items(&source.body, |name| name.starts_with("acceptance"));
        }
        let named = |kind: &str, lines, text: &str| Criterion {
            id: format!("{}:{kind}", source.reference),
            source: source.reference.clone(),
            lines,
            digest: Digest::of(text),
        };
        if found.is_empty() {
            let count = source.body.lines().count();
            all.push(named("whole", [1, count.max(1)], &source.body));
        }
        for (number, (lines, text)) in (1..).zip(found) {
            all.push(named(&format!("{kind}:{number}"), lines, &text));
        }
    }
    all
}

/// A GitLab epic, by its group and number, or by its page without a host.
static EPIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[\s(\[,;])([A-Za-z0-9._/-]*)&([1-9][0-9]*)\b|/groups/([A-Za-z0-9._/-]+?)/-/(?:epics|work_items)/([1-9][0-9]*)\b",
    )
    .expect("a constant pattern")
});

/// An address: its scheme, its host and the rest.
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(https?)://([^/\s]+)/([^\s()<>\[\]"'|,;]*)"#).expect("a constant pattern")
});

/// The page of an issue or an epic.
struct Page<'a> {
    scheme: &'a str,
    host: &'a str,
    /// The project, or `groups/<group>`.
    owner: &'a str,
    number: &'a str,
    /// Its address, without what follows the number.
    address: &'a str,
}

impl<'a> Page<'a> {
    fn of(found: &Captures<'a>) -> Option<Self> {
        let part = |at: usize| found.get(at).map(|it| it.as_str());
        let path = part(3)?;
        let (owner, rest) = match path.split_once("/-/") {
            Some((owner, rest)) => {
                let mut kinds = ["issues/", "work_items/", "epics/"].iter();
                (owner, kinds.find_map(|kind| rest.strip_prefix(kind))?)
            }
            None => path.split_once("/issues/")?,
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let (number, after) = rest.split_at(digits);
        let goes_on = after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if owner.is_empty() || digits == 0 || number.starts_with('0') || goes_on {
            return None;
        }
        let whole = part(0)?;
        Some(Self {
            scheme: part(1)?,
            host: part(2)?,
            owner,
            number,
            address: &whole[..whole.len() - after.len()],
        })
    }

    fn is_at(&self, host: &str) -> bool {
        let named = match self.scheme {
            "http" => self.host.strip_suffix(":80").unwrap_or(self.host),
            _ => self.host,
        };
        let same = GitLabHost::parse(named).is_ok_and(|it| Ok(it) == GitLabHost::parse(host));
        same || named.eq_ignore_ascii_case("www.github.com") && host == "github.com"
    }

    /// Its reference on the forge at `host`, or its address when it is elsewhere.
    fn name(&self, projects: &[&str], host: &str) -> String {
        let number = self.number;
        match self.owner.strip_prefix("groups/") {
            _ if !self.is_at(host) => self.address.to_owned(),
            Some(group) => format!("{group}&{number}"),
            None => {
                let mut known = projects.iter();
                let known = known.find(|known| known.eq_ignore_ascii_case(self.owner));
                format!("{}#{number}", known.copied().unwrap_or(self.owner))
            }
        }
    }
}

/// `text` without its code.
fn prose(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let mut prose = String::new();
    for (at, line) in lines.iter().enumerate() {
        if fenced.contains(&at) {
            continue;
        }
        // An odd backtick opens nothing.
        let parts: Vec<&str> = line.split('`').collect();
        for (at, part) in parts.iter().enumerate() {
            if at % 2 == 0 || at + 1 == parts.len() {
                prose.push_str(part);
            }
            prose.push(' ');
        }
        prose.push('\n');
    }
    prose
}

/// A project's issue by the project's own name, without its group.
static SIBLING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s(\[,;])([A-Za-z0-9_][A-Za-z0-9._-]*)#([1-9][0-9]*)\b")
        .expect("a constant pattern")
});

/// The issues that `text`, of an issue of `projects`' first, names outside its
/// code. One of another forge than that at `host` is named by its page.
///
/// On GitLab, where the text is one of `group`, it gives the epics too, and
/// `<project>#<n>` of the same group. A word with a number, as `step#3`, looks the
/// same: only somebody who reads it can tell.
#[must_use]
pub fn named_in(text: &str, projects: &[&str], group: Option<&str>, host: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !names.iter().any(|it| it.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    };
    let prose = prose(text);
    let prose = ADDRESS.replace_all(&prose, |found: &Captures<'_>| {
        // The rest of a page's address names no issue.
        Page::of(found).map_or_else(
            || found[0].to_owned(),
            |page| {
                add(page.name(projects, host));
                " ".to_owned()
            },
        )
    });
    let issues = issues_named(&prose, projects).into_iter();
    // `../docs#3` is a link to a file.
    issues.filter(|name| is_issue(name)).for_each(&mut add);
    if let Some(own) = group {
        for found in SIBLING.captures_iter(&prose) {
            add(format!("{own}/{}#{}", &found[1], &found[2]));
        }
        for found in EPIC.captures_iter(&prose) {
            let part = |at: usize| found.get(at).map(|it| it.as_str());
            let path = part(1).or_else(|| part(3)).filter(|path| !path.is_empty());
            let number = part(2).or_else(|| part(4)).unwrap_or_default();
            add(format!("{}&{number}", path.unwrap_or(own)));
        }
    }
    names
}

/// Whether `reference` names an issue: `<project>#<n>`. A project's name can
/// begin with a dot, as `.github` does.
fn is_issue(reference: &str) -> bool {
    let of_project = |(project, number): (&str, &str)| {
        let whole =
            |part: &str| !matches!(part, "" | "." | "..") && !part.contains(char::is_whitespace);
        number.parse::<u64>().is_ok_and(|number| number > 0)
            && project.contains('/')
            && project.split('/').all(whole)
    };
    reference.rsplit_once('#').is_some_and(of_project)
}

/// Whether `reference` names an issue or an epic, of this forge or, by its page,
/// of another.
#[must_use]
pub fn is_source(reference: &str) -> bool {
    is_issue(reference) || is_group_epic(reference) || is_elsewhere(reference)
}

/// Whether `reference` is the page of an issue of another forge.
#[must_use]
pub fn is_elsewhere(reference: &str) -> bool {
    let found = ADDRESS.captures(reference);
    found.is_some_and(|found| found[0] == *reference && Page::of(&found).is_some())
}

/// Whether `reference` names a GitLab epic.
#[must_use]
pub fn is_group_epic(reference: &str) -> bool {
    !is_elsewhere(reference) && reference.contains('&')
}

/// An interface as the text of a PR says it: an item beneath a heading on
/// interfaces.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    /// `<PR>:interface:<n>`.
    pub id: String,
    pub text: String,
}

/// The interfaces that `text`, of `pr`, says it changes.
#[must_use]
pub fn said(pr: &str, text: &str) -> Vec<Said> {
    (1..)
        .zip(items(text, |name| name.contains("interface")))
        .map(|(number, (_, text))| Said {
            id: format!("{pr}:interface:{number}"),
            text,
        })
        .collect()
}

/// A path that a change touches, and how many lines it adds and removes there.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Touched {
    pub path: TreePath,
    pub lines: usize,
}

/// The paths of `files` in `tree`, both sides of a rename.
fn touched(tree: &str, files: &[FileChange]) -> Result<Vec<Touched>, String> {
    let mut all: BTreeMap<TreePath, usize> = BTreeMap::new();
    for file in files {
        let path = |name: &str| TreePath::new(&format!("{tree}/{name}"));
        *all.entry(path(&file.path)?).or_default() += file.lines.len();
        if let Some(from) = &file.from {
            all.entry(path(from)?).or_default();
        }
    }
    Ok(all
        .into_iter()
        .map(|(path, lines)| Touched { path, lines })
        .collect())
}

/// One PR as it landed: the reference to its landing record, and what git
/// shows of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub pr: String,
    pub child: String,
    pub step: String,
    /// The name of the tree it landed in.
    pub tree: String,
    /// The commits that its patch lies between, unless it is unknown.
    pub before: Option<Commit>,
    pub last: Option<Commit>,
    /// The identity of its patch in its landing record.
    pub identity: Option<String>,
    /// `attributed`, `partly: <why>` or `unknown: <why>`.
    pub sure: String,
    /// `stands`, or what took it back or made it again.
    pub standing: String,
    /// The PR that brought it in, and counts it.
    pub within: Option<String>,
    /// Of the PR's title and description.
    pub text: Digest,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub said: Vec<Said>,
    /// Empty for one that is unknown or within another.
    pub paths: Vec<Touched>,
}

/// A reference as the name of a file: `acme~app+12`. A project's name can't go on
/// with the [`MARK`], so a text with the file's name is seen to name the project.
#[must_use]
pub fn file_name(reference: &str) -> String {
    as_name(reference).replace(['#', '!', '&'], &MARK.to_string())
}

impl Change {
    /// The name of the file with its patch, beside a snapshot.
    #[must_use]
    pub fn patch(&self) -> String {
        format!("{}.patch", file_name(&self.pr))
    }

    /// The commits that its patch lies between, for one that has a patch.
    #[must_use]
    pub fn patched(&self) -> Option<(&Commit, &Commit)> {
        let between = self.before.as_ref().zip(self.last.as_ref());
        between.filter(|_| !self.paths.is_empty())
    }

    /// `landing` of `child` as `git` shows it at the commit `at`, with the
    /// `text` of its PR.
    ///
    /// # Errors
    /// Its patch can't be read, or is not the one on record.
    pub fn of(
        git: &impl LandedGit,
        (landed, landing): (&Landed, &Landing),
        child: &str,
        text: &str,
        at: &str,
    ) -> Result<Self, String> {
        let counted = landing.within.is_none() && landing.range().is_some();
        let files = if counted {
            patch_of(git, landing, at)?
        } else {
            Vec::new()
        };
        Self::with((landed, landing), child, text, &files)
    }

    /// `landing` of `child` whose patch is `files`.
    ///
    /// # Errors
    /// A path that can't be named.
    pub fn with(
        (landed, landing): (&Landed, &Landing),
        child: &str,
        text: &str,
        files: &[FileChange],
    ) -> Result<Self, String> {
        let tree = tree_name(landing.project(), &landing.branch);
        let range = landing.range();
        Ok(Self {
            pr: landing.pr.clone(),
            child: child.to_owned(),
            step: landing.step.clone(),
            before: range.map(|(before, _)| Commit::new(before)).transpose()?,
            last: range.map(|(_, last)| Commit::new(last)).transpose()?,
            identity: landing.identity.clone(),
            sure: landing.sure.to_string(),
            standing: landed.standing(&landing.pr).to_string(),
            within: landing.within.clone(),
            text: Digest::of(text),
            description: text.to_owned(),
            said: said(&landing.pr, text),
            paths: touched(&tree, files)?,
            tree,
        })
    }

    /// Read it anew in `git`, where its target is at `head`: its patch.
    ///
    /// # Errors
    /// Names what is missing, or not as it was.
    pub fn again(&self, git: &impl LandedGit, head: &str) -> Result<Vec<FileChange>, String> {
        let (Some(before), Some(last)) = (&self.before, &self.last) else {
            return Err(self.sure.clone());
        };
        for commit in [before, last] {
            if git.parents(commit.as_str()).is_err() {
                return Err(format!("the commit {commit} can't be read"));
            }
        }
        if !git.is_ancestor(last.as_str(), head)? {
            return Err(LEFT_TARGET.to_owned());
        }
        let files = git.changes(before.as_str(), last.as_str())?;
        if identity(&files) == self.identity && touched(&self.tree, &files)? == self.paths {
            Ok(files)
        } else {
            Err("its commits give another patch than was read".to_owned())
        }
    }

    /// Whether its landing is on record as exactly the PR's change.
    #[must_use]
    pub fn is_sure(&self) -> bool {
        self.sure == Sure::Attributed.to_string()
    }
}

/// A commit after a landing that touches what the epic landed: context, and no
/// work of the epic's own.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LaterEdit {
    pub tree: String,
    pub commit: Commit,
    /// `reverts`, `reapplies` or `edits`.
    pub relation: String,
    /// The landing it takes back or makes again.
    pub pr: Option<String>,
    /// The landings of whose own lines it removes some.
    pub same_lines: Vec<String>,
    pub paths: Vec<Touched>,
}

impl LaterEdit {
    /// The name of the file with its patch, beside a snapshot.
    #[must_use]
    pub fn patch(&self) -> String {
        format!("later-{}.patch", self.commit)
    }
}

/// The later commits up to the head of `pinned` that `landed` relates to the
/// epic's `changes`.
///
/// # Errors
/// A commit that can't be read.
pub fn later_edits(
    git: &impl LandedGit,
    landed: &Landed,
    pinned: &Pinned,
    changes: &[Change],
) -> Result<Vec<LaterEdit>, String> {
    let tree = pinned.tree();
    // A commit that isn't in the clone isn't in the branch.
    let is_read = |commit: &str| {
        Ok::<_, String>(
            git.parents(commit).is_ok() && git.is_ancestor(commit, pinned.head.as_str())?,
        )
    };
    let own: Vec<&Change> = changes
        .iter()
        .filter(|change| change.tree == tree)
        .collect();
    let mut added: Vec<(&Change, BTreeSet<(String, String)>)> = Vec::new();
    for change in &own {
        if let (Some(before), Some(last)) = (&change.before, &change.last)
            && !change.paths.is_empty()
            && is_read(last.as_str())?
        {
            let files = git.changes(before.as_str(), last.as_str())?;
            added.push((change, lines_of(&files, '+')));
        }
    }
    let mut edits = Vec::new();
    for later in &landed.later {
        // A landing that takes another back is told as the epic's own change.
        let of_epic = own.iter().any(|change| {
            change
                .last
                .as_ref()
                .is_some_and(|last| last.as_str() == later.commit)
        });
        let on = (later.project.as_str(), later.branch.as_str());
        if on != (pinned.project.as_str(), pinned.branch.as_str())
            || of_epic
            || !is_read(&later.commit)?
        {
            continue;
        }
        let parents = git.parents(&later.commit)?;
        let parent = parents.first().ok_or("a later commit has no parent")?;
        let files = git.changes(parent, &later.commit)?;
        let gone = lines_of(&files, '-');
        let mut same: Vec<String> = Vec::new();
        for (change, lines) in &added {
            // What the commit was made before is not its work.
            let last = change.last.as_ref().map_or("", Commit::as_str);
            if !lines.is_disjoint(&gone) && git.is_ancestor(last, &later.commit)? {
                same.push(change.pr.clone());
            }
        }
        edits.push(LaterEdit {
            tree: tree.clone(),
            commit: Commit::new(&later.commit)?,
            relation: later.relation.as_str().to_owned(),
            pr: later.pr.clone(),
            same_lines: same,
            paths: touched(&tree, &files)?,
        });
    }
    Ok(edits)
}

/// The lines of `files` that begin with `sign` and say something, each with its
/// path.
fn lines_of(files: &[FileChange], sign: char) -> BTreeSet<(String, String)> {
    let mut lines = BTreeSet::new();
    for file in files {
        // A line that a rename took along is told by the old name.
        let path = match (&file.from, sign) {
            (Some(from), '-') => from,
            _ => &file.path,
        };
        for line in &file.lines {
            if let Some(line) = line.strip_prefix(sign)
                && line.contains(char::is_alphanumeric)
            {
                lines.insert((path.clone(), line.to_owned()));
            }
        }
    }
    lines
}

/// What a child's review, or the last cycle's, hands on.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Handed {
    /// Named in the landing record, as `unread:q3`, and told in neutral words where its name
    /// says too little.
    Named(String),
    /// A last repair that nobody checked.
    Repair(Box<LastRepair>),
    Disagreement(left::Carried),
    /// A serious defect whose condition is not met.
    Open(Open),
    /// Coverage that nobody gave.
    Gap(Gap),
}

impl Handed {
    /// The files that its repair changed, as far as it knows them.
    #[must_use]
    pub fn changed(&self) -> Vec<String> {
        match self {
            Self::Repair(repair) => {
                let paths = repair.changes.iter().flat_map(|it| &it.paths);
                paths.map(ToString::to_string).collect()
            }
            Self::Open(open) => open.changed.clone(),
            _ => Vec::new(),
        }
    }

    /// What it says of the code, and the evidence, for a judge who may know no
    /// earlier judgment: without a grade, an outcome, a side or a reviewer.
    #[must_use]
    pub fn facts(&self) -> Vec<String> {
        match self {
            Self::Named(name) => vec![name.clone()],
            Self::Repair(repair) => {
                let due = &repair.due;
                let mut facts: Vec<String> = repair.commits().collect();
                facts.extend([
                    format!("fixed in {}", repair.fix.commit),
                    format!("failure: {}", due.failure),
                    format!("required: {}", due.required),
                ]);
                facts.extend(due.cases.iter().map(|case| format!("case: {case}")));
                facts.push(format!("changed since: {}", repair.fix.change));
                facts.extend(due.evidence.iter().map(shown));
                facts.extend(repair.fix.evidence().iter().map(shown));
                facts
            }
            Self::Disagreement(one) => {
                let mut facts = one.about.clone();
                for said in one.said.iter().map(|it| &it.verdict) {
                    let reasons = [Some(&said.why), said.changed.as_ref()];
                    facts.extend(reasons.into_iter().flatten().map(|it| shown(&evidence(it))));
                }
                facts
            }
            Self::Open(open) => vec![open.why.clone()],
            Self::Gap(gap) => vec![match &gap.what {
                Some(Obligation::Requirement(id)) => {
                    format!("the requirement {id} was not examined")
                }
                Some(Obligation::Interface(name)) => {
                    format!("the interface {name} was not examined")
                }
                Some(Obligation::Carried(_)) | None => {
                    "a part of that review was not made".to_owned()
                }
            }],
        }
    }
}

/// `one` as the line that [`Handed::facts`] has of it.
pub(super) fn shown(one: &Evidence) -> String {
    let Evidence {
        kind,
        reference,
        shows,
    } = one;
    format!("{} {reference}: {shows}", kind.word())
}

/// One carried item.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    pub id: ItemId,
    /// The step it comes from; `None` for the epic's own review.
    pub step: Option<String>,
    /// The PRs of that step which a check reads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prs: Vec<String>,
    pub what: Handed,
    /// For a gap of the last cycle in an obligation, what the obligation demanded.
    /// Its id goes by the numbers of its criteria, which are others when somebody
    /// adds one above them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demands: Option<Vec<Demand>>,
}

/// The words of a pull request or a commit, as somebody names them.
static OWN_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    let request = "(?:pull request|merge request|PR|MR)";
    let words = "(?:description|title|body)";
    let pattern = format!(
        r"(?i)\b{request}(?:\s+\S*\d+)?(?:['’]s)?\s+{words}\b|\b{words}\s+(?:of|in)\s+(?:\w+\s+)?{request}\b|\bcommit(?:['’]s)?\s+messages?\b|\bmessages?\s+of\s+(?:\w+\s+){{0,2}}commits?\b"
    );
    Regex::new(&pattern).expect("a pattern")
});

impl Carried {
    /// Whether the review left it without a repair, so that nobody has to look again.
    #[must_use]
    pub fn is_leave(&self) -> bool {
        matches!(&self.what, Handed::Disagreement(it) if it.outcome == Settled::Left)
    }

    /// Whether it asks about what a pull request or a commit says of itself. Only the
    /// failure tells that, as the earlier review put it, and no code or test was shown
    /// for it or for its repair: code can handle such words too.
    #[must_use]
    pub fn is_about_words(&self) -> bool {
        let evidence = self.what.facts();
        let is_of_code = |line: &str| {
            ["code ", "test "].iter().any(|kind| {
                let rest = line.strip_prefix(kind);
                rest.is_some_and(|it| it.split(": ").next() != Some(NONE))
            })
        };
        if evidence.iter().flat_map(|it| it.lines()).any(is_of_code) {
            return false;
        }
        let asks = match &self.what {
            Handed::Named(name) => name.clone(),
            Handed::Repair(repair) => repair.due.failure.clone(),
            Handed::Disagreement(one) => one.about.join("\n"),
            Handed::Open(open) => {
                let failure = open.why.split("\nRequired:").next().unwrap_or_default();
                let kinds = ["code", "test", "contract", "run"];
                let is_evidence =
                    |line: &&str| line.split(' ').next().is_some_and(|it| kinds.contains(&it));
                let lines: Vec<&str> = failure.lines().filter(|it| !is_evidence(it)).collect();
                lines.join("\n")
            }
            Handed::Gap(_) => String::new(),
        };
        OWN_WORDS.is_match(&asks)
    }
}

/// A criterion by what it says, wherever it stands in its source.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Demand {
    pub source: String,
    /// The digest of its text without its list's mark.
    pub said: Digest,
}

/// `parts` as one item's id: whatever an id can't hold becomes `-`.
fn item_id(parts: &[&str]) -> Result<ItemId, String> {
    let kept = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let text = parts.join(".");
    ItemId::new(&text.replace(|c| !kept(c), "-"))
}

/// The part of an item's id that says that the item is kept private.
const KEPT_PRIVATE: &str = "kept-private";

/// `id` as that of an item that is kept private. Each claim on the item names it, so
/// what becomes of it in a later review is known to be private too.
///
/// # Errors
/// As [`ItemId::new`].
pub fn kept_private(id: &ItemId) -> Result<ItemId, String> {
    if is_kept_private(id) {
        return Ok(id.clone());
    }
    item_id(&[KEPT_PRIVATE, id.as_str()])
}

/// Whether `id` is one that [`kept_private`] gave, or has one in it.
#[must_use]
pub fn is_kept_private(id: &ItemId) -> bool {
    id.as_str().split('.').any(|part| part == KEPT_PRIVATE)
}

/// `id` without the mark that [`kept_private`] puts before it.
#[must_use]
pub fn bare_name(id: &ItemId) -> &str {
    unmarked_name(id.as_str())
}

fn unmarked_name(name: &str) -> &str {
    let rest = name.strip_prefix(KEPT_PRIVATE);
    rest.and_then(|it| it.strip_prefix('.')).unwrap_or(name)
}

/// What the landing record names of `landing`, whose step is in `table`, but for the file
/// of what its review left: [`carried_from`] has the items of that one, and with them
/// what was capped or disputed.
///
/// # Errors
/// A step without a name.
pub fn carried_by(landing: &Landing, table: &StateTable) -> Result<Vec<Carried>, String> {
    let row = table.get(&landing.step);
    let one = |name: &String| {
        // The name alone tells nobody what to look at.
        let is_unread = name.starts_with(LEFT_UNREAD);
        // Each PR of the step has an item of its own then: one can hold where another doesn't.
        let id = if is_unread {
            item_id(&[&landing.step, name, &landing.pr])?
        } else {
            item_id(&[&landing.step, name])?
        };
        let id = if name.starts_with(LEFT_ALONE) && is_of_others(row) {
            kept_private(&id)?
        } else {
            id
        };
        let told = if is_unread {
            let at = |commit: &Option<String>| commit.clone().unwrap_or_else(|| "-".to_owned());
            format!(
                "{name}: {} merged at {}, landed as {}, and nobody is on record as having read it. Read its change: this item holds unless something serious is wrong there",
                landing.pr,
                at(&landing.head),
                at(&landing.last)
            )
        } else if name.starts_with(LEFT_ALONE) {
            alone(name, landing, row)
        } else {
            name.clone()
        };
        Ok(Carried {
            id,
            step: Some(landing.step.clone()),
            prs: Vec::new(),
            what: Handed::Named(told),
            demands: None,
        })
    };
    let starts = |name: &String, all: &[&str]| all.iter().any(|it| name.starts_with(it));
    let is_listed = landing.left.iter().any(|it| starts(it, &[LEFT_REMAINDER]));
    let names = landing.left.iter();
    names
        .filter(|it| !starts(it, &[LEFT_REMAINDER]))
        .filter(|it| !(is_listed && starts(it, &[LEFT_CAPPED, LEFT_DISPUTED])))
        .map(one)
        .collect()
}

/// Whether a decision in the note of `row` was one for another step too: its words can be
/// of that one, which fewer may read. Nothing here knows who may.
fn is_of_others(row: Option<&Step>) -> bool {
    let mut entries = row.into_iter().flat_map(|row| deciding::entries(&row.note));
    entries.any(|entry| deciding::steps_of(entry).next().is_some())
}

/// What the step of `landing` settled without a reviewer or the operator, `name` in the
/// landing record: where, and each decision that its `row` tells.
fn alone(name: &str, landing: &Landing, row: Option<&Step>) -> String {
    let prs = row.map_or_else(|| landing.pr.clone(), |row| row.mr.join(", "));
    let mut told = format!(
        "{name}: the step {} ({prs}) settled this many findings and questions without a reviewer or the operator",
        landing.step
    );
    let mut decisions = row.into_iter().flat_map(|row| deciding::entries(&row.note));
    if let Some(first) = decisions.next() {
        for one in std::iter::once(first).chain(decisions) {
            told.push_str("\n- ");
            told.push_str(one);
        }
    } else {
        told.push_str(", and no record tells which");
    }
    told.push_str(
        "\nRead what its PRs changed: this item holds unless something serious is wrong there",
    );
    told
}

/// The item of a `step` whose record names no file of what its review left: nobody
/// knows then what that is.
///
/// # Errors
/// A step without a name.
pub fn unknown_rest(step: &str) -> Result<Carried, String> {
    const NAME: &str = "no-remainder";
    Ok(Carried {
        id: item_id(&[step, NAME])?,
        step: Some(step.to_owned()),
        prs: Vec::new(),
        what: Handed::Named(NAME.to_owned()),
        demands: None,
    })
}

/// The items that a review's last round left.
///
/// # Errors
/// An item that can't be named.
pub fn carried_from(left: &Left) -> Result<Vec<Carried>, String> {
    let (step, whose) = match &left.place.unit {
        Unit::Child { step } => (Some(step.clone()), step.clone()),
        Unit::Epic { cycle } => (None, format!("cycle-{cycle}")),
        _ => return Err(format!("{} hands nothing on to a cycle", left.place)),
    };
    let mut items = Vec::new();
    let mut add = |kind: &str, name: &str, what: Handed| {
        // Two names can come to one id: the later one is numbered.
        let taken = |id: &ItemId, items: &[Carried]| items.iter().any(|item| item.id == *id);
        let mut id = item_id(&[&whose, kind, name])?;
        for number in 2.. {
            if !taken(&id, &items) {
                break;
            }
            id = item_id(&[&whose, kind, name, &number.to_string()])?;
        }
        items.push(Carried {
            id,
            step: step.clone(),
            prs: Vec::new(),
            what,
            demands: None,
        });
        Ok::<_, String>(())
    };
    for repair in &left.repairs {
        let name = match &repair.due.cause {
            Cause::Item(item) => item.to_string(),
            cause => cause.to_string(),
        };
        add("repair", &name, Handed::Repair(Box::new(repair.clone())))?;
    }
    // One that is repaired, since a voice maintained that it is severe, is looked at again.
    // One that a child's review left is settled, and is told apart ([`Carried::is_leave`]).
    // What a cycle left is among the claims of its rounds.
    for one in &left.disagreements {
        let kind = match &one.outcome {
            Settled::Repair { .. } => "disagreement",
            Settled::Left if step.is_some() => "leave",
            Settled::Left | Settled::File => continue,
        };
        add(kind, one.item.as_str(), Handed::Disagreement(one.clone()))?;
    }
    for one in &left.open {
        add("open", one.item.as_str(), Handed::Open(one.clone()))?;
    }
    for gap in &left.gaps {
        let name = format!("{}.{}", gap.reviewer, gap.assignment);
        add("gap", &name, Handed::Gap(gap.clone()))?;
    }
    Ok(items)
}

/// How the name of an item of [`shown_before`] begins.
const BEFORE: &str = "review-";

/// Whether `item` is one of [`shown_before`]: nothing that a lost review agreed on counts.
#[must_use]
pub fn is_shown_before(item: &Carried) -> bool {
    let review = bare_name(&item.id).strip_prefix(BEFORE);
    let review = review.and_then(|it| it.split_once('.'));
    item.step.is_none() && review.is_some_and(|(number, _)| number.parse::<u32>().is_ok())
}

/// What the posted `records` of lost reviews say that no landed step of `table` repaired.
///
/// What the operator `moved` out of the epic isn't among it, and what a later round found
/// again counts as it was found last.
/// Nothing tells whether it still holds, so the new review is handed it. What is private
/// was posted without its text, and nobody has that. What was told before it became private
/// is handed on as private.
///
/// # Errors
/// As [`ItemId::new`].
pub fn shown_before(
    records: &[Findings],
    table: &StateTable,
    moved: &BTreeSet<(u32, Reference)>,
) -> Result<Vec<Carried>, String> {
    let mut all: Vec<Carried> = Vec::new();
    let of = |it: &Findings| it.review.unwrap_or(1);
    let same = |one: &Findings, two: &Findings| (of(one), &one.project) == (of(two), &two.project);
    for record in records {
        let review = record.review.unwrap_or(1);
        let landed = table.steps.iter().filter(|it| it.state.is_landed());
        let repaired: BTreeSet<Reference> =
            landed.flat_map(|it| repaired_before(it, review)).collect();
        for finding in &record.findings {
            let reference = record.reference(finding.number);
            let Some(told) = finding.told.as_ref().filter(|_| !finding.private) else {
                continue;
            };
            // The same defect, each time that a round found it. One without its text says
            // nothing in the place of this.
            let each = records.iter().filter(|it| same(it, record)).flat_map(|it| {
                let own = it.findings.iter();
                let own = own.filter(|it| it.known_as() == finding.known_as() && !it.private);
                own.map(|one| it.reference(one.number))
            });
            let mut is_over = repaired.contains(&reference);
            for other in each {
                is_over |= other.order() > reference.order();
                is_over |= moved.contains(&(review, other));
            }
            if is_over {
                continue;
            }
            let mut id = item_id(&[&format!("{BEFORE}{review}"), &reference.to_string()])?;
            // It can have become private later, in any project.
            let of_review = records.iter().filter(|it| of(it) == review);
            let mut alike = of_review.flat_map(|it| &it.findings);
            if alike.any(|it| it.private && it.known_as() == finding.known_as()) {
                id = kept_private(&id)?;
            }
            let mut why = format!("{}\n\n{}", told.due.failure, told.due.required);
            for one in &told.due.evidence {
                why.push('\n');
                why.push_str(&shown(one));
            }
            all.push(Carried {
                id,
                step: None,
                prs: Vec::new(),
                what: Handed::Open(Open {
                    item: finding.known_as().clone(),
                    severity: finding.severity,
                    why,
                    changed: Vec::new(),
                }),
                demands: None,
            });
        }
    }
    Ok(all)
}

/// Let `carried` say what a check found wrong there, by the names in its `harms`.
///
/// An item with a private harm is private from then on. The check was of the repairs of `cycle`, and
/// what that cycle hands on may have the same harm already, by its other name.
///
/// # Errors
/// As [`ItemId::new`].
pub fn found_wrong(carried: &mut Vec<Carried>, harms: &[Harm], cycle: u8) -> Result<(), String> {
    for harm in harms {
        let is_it = |it: &Carried| is_harm(&it.id, &harm.defect, cycle);
        let is_private = |it: &Carried| is_it(it) && is_kept_private(&it.id);
        let id = if harm.private || carried.iter().any(is_private) {
            kept_private(&harm.defect)?
        } else {
            harm.defect.clone()
        };
        let own = carried
            .iter()
            .position(|it| bare_name(&it.id) == bare_name(&harm.defect));
        let own = own.or_else(|| carried.iter().position(is_it));
        // A later finding in one of its files may be about it.
        let changed = own.filter(|_| is_kept_private(&id));
        let what = Handed::Open(Open {
            item: harm.defect.clone(),
            severity: harm.severity,
            why: harm.why.clone(),
            changed: changed.map_or_else(Vec::new, |at| carried[at].what.changed()),
        });
        if let Some(at) = own {
            (carried[at].id, carried[at].what) = (id.clone(), what);
            carried.retain(|it| it.id == id || !is_it(it));
        } else {
            carried.push(Carried {
                id,
                step: None,
                prs: Vec::new(),
                what,
                demands: None,
            });
        }
    }
    Ok(())
}

/// Whether `item`, which a cycle after `cycle` was handed, is the harm `defect` that the
/// check of the repairs of `cycle` left.
///
/// It goes by the harm's own name, as [`found_wrong`] gives it, or by that of
/// [`carried_from`]. Either can be marked as private, and the second in its middle too.
#[must_use]
pub fn is_harm(item: &ItemId, defect: &ItemId, cycle: u8) -> bool {
    let (item, defect) = (bare_name(item), bare_name(defect));
    let handed = item.strip_prefix(&format!("cycle-{cycle}.open."));
    item == defect || handed.is_some_and(|it| unmarked_name(it) == defect)
}

/// A direct child of the epic, or a step without an issue.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Child {
    /// The reference of its issue; without one, the step's name.
    pub name: String,
    /// The steps that build it: a split has several.
    pub steps: Vec<String>,
}

/// What couldn't be read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Missing {
    /// The project, issue or PR.
    pub what: String,
    pub why: String,
}

/// What a child brings, as it was read at a landing or at the freeze.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Gathered {
    pub sources: Vec<Source>,
    pub children: Vec<Child>,
    /// In landing order on each target.
    pub changes: Vec<Change>,
    pub carried: Vec<Carried>,
    /// What the children's reviews left without a repair ([`Carried::is_leave`]), those
    /// of the earlier cycles' children among them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves: Vec<Carried>,
}

impl Gathered {
    /// Take over what `other` brings, in place of what is there of the same
    /// name.
    pub fn take(&mut self, other: Self) {
        fn put<T, K: PartialEq>(all: &mut Vec<T>, new: Vec<T>, key: impl Fn(&T) -> K) {
            for one in new {
                match all.iter().position(|it| key(it) == key(&one)) {
                    Some(at) => all[at] = one,
                    None => all.push(one),
                }
            }
        }
        for child in other.children {
            match self.children.iter_mut().find(|it| it.name == child.name) {
                Some(known) => {
                    for step in child.steps {
                        if !known.steps.contains(&step) {
                            known.steps.push(step);
                        }
                    }
                }
                None => self.children.push(child),
            }
        }
        put(&mut self.sources, other.sources, |it| it.reference.clone());
        put(&mut self.changes, other.changes, |it| it.pr.clone());
        put(&mut self.carried, other.carried, |it| it.id.clone());
        put(&mut self.leaves, other.leaves, |it| it.id.clone());
    }

    /// Put the changes of `tree` into the order of `line`, its commits from the
    /// oldest on, among the places they have.
    pub fn order(&mut self, tree: &str, line: &[String]) {
        let place = |change: &Change| {
            let last = change.last.as_ref().map(Commit::as_str);
            last.and_then(|last| line.iter().position(|commit| commit == last))
        };
        let is = |at: &usize| self.changes[*at].tree == tree && place(&self.changes[*at]).is_some();
        let slots: Vec<usize> = (0..self.changes.len()).filter(is).collect();
        let mut own: Vec<Change> = slots.iter().map(|at| self.changes[*at].clone()).collect();
        own.sort_by_key(|change| place(change));
        for (slot, change) in slots.into_iter().zip(own) {
            self.changes[slot] = change;
        }
    }

    /// How `grown`, what the landings brought one by one, differs from this,
    /// read at the freeze: a line for each. What `earlier` cycles read already
    /// is no difference.
    #[must_use]
    pub fn differences(&self, grown: &Self, earlier: &[Snapshot]) -> Vec<String> {
        let mut lines = Vec::new();
        for change in &self.changes {
            let Some(known) = grown.changes.iter().find(|it| it.pr == change.pr) else {
                lines.push(format!("changed {}: it was left out", change.pr));
                continue;
            };
            let commits = |it: &Change| (it.before.clone(), it.last.clone(), it.paths.clone());
            let differs: Vec<&str> = [
                ("its text", known.text != change.text),
                ("its commits", commits(known) != commits(change)),
                ("its certainty", known.sure != change.sure),
                ("what became of it", known.standing != change.standing),
                ("what brought it in", known.within != change.within),
            ]
            .into_iter()
            .filter_map(|(what, differs)| differs.then_some(what))
            .collect();
            if !differs.is_empty() {
                lines.push(format!("changed {}: {}", change.pr, differs.join(", ")));
            }
        }
        for known in &grown.changes {
            let read = |it: &Snapshot| it.gathered.changes.iter().any(|it| it.pr == known.pr);
            if !(self.changes.iter().any(|it| it.pr == known.pr) || earlier.iter().any(read)) {
                lines.push(format!("changed {}: it is not there now", known.pr));
            }
        }
        for source in &self.sources {
            let Some(known) = grown
                .sources
                .iter()
                .find(|it| it.reference == source.reference)
            else {
                continue;
            };
            if known.digest == source.digest {
                continue;
            }
            let digests = |source: &Source| -> BTreeMap<String, Digest> {
                let all = criteria(std::slice::from_ref(source)).into_iter();
                all.map(|one| (one.id, one.digest)).collect()
            };
            let (before, now) = (digests(known), digests(source));
            let ids: BTreeSet<&String> = before.keys().chain(now.keys()).collect();
            let ids: Vec<&str> = ids
                .into_iter()
                .filter(|id| before.get(*id) != now.get(*id))
                .map(String::as_str)
                .collect();
            lines.push(if ids.is_empty() {
                format!("changed {}: its text", source.reference)
            } else {
                format!("changed {}: {}", source.reference, ids.join(", "))
            });
        }
        for item in &self.carried {
            let known = grown.carried.iter().find(|it| it.id == item.id);
            if known.is_some_and(|known| known != item) {
                lines.push(format!("changed {}: what is carried on", item.id));
            }
        }
        lines
    }
}

/// `record` with each project of `moves`, from its old name to its new one in
/// their order, under the name that it has now.
///
/// What names no project stays as it is: a source's title and text, its page, a
/// branch, an interface's name, and the reasons that somebody gave. So it is for comparing with new records: the record
/// itself, whose id others name, is never rewritten.
///
/// # Errors
/// A record that isn't one with the other names.
pub fn renamed<T: Serialize + DeserializeOwned>(
    record: &T,
    moves: &[(String, String)],
) -> Result<T, String> {
    let mut value = serde_json::to_value(record).map_err(|error| error.to_string())?;
    rename(&mut value, moves);
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn rename(value: &mut Value, moves: &[(String, String)]) {
    match value {
        Value::String(text) => {
            for (from, to) in moves {
                let [old, new] = [from, to].map(|name| tree_name(name, ""));
                *text = text.strip_prefix(&old).map_or_else(
                    || rename_project(text, from, to),
                    |rest| format!("{new}{rest}"),
                );
            }
        }
        Value::Array(all) => all.iter_mut().for_each(|one| rename(one, moves)),
        Value::Object(all) => {
            // An interface's name is its own.
            let is_interface = all.contains_key("producers");
            let as_read = |key: &str| {
                matches!(
                    key,
                    "title"
                        | "body"
                        | "comments"
                        | "url"
                        | "why"
                        | "text"
                        | "branch"
                        | "description"
                        | "messages"
                ) || matches!(key, "requirement" | "reason" | "none")
                    || is_interface && key == "name"
            };
            let all = all.iter_mut().filter(|(key, _)| !as_read(key));
            all.for_each(|(_, one)| rename(one, moves));
        }
        _ => {}
    }
}

/// What the landings brought one by one while the epic ran.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grown {
    pub place: Place,
    pub gathered: Gathered,
}

impl Record for Grown {
    const KIND: &'static str = "epic-grown";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The place of the records of `cycle` of `epic`'s review: its rounds share
/// them.
#[must_use]
pub fn place(epic: &str, cycle: u8) -> Place {
    Place {
        subject: epic.to_owned(),
        unit: Unit::Epic { cycle },
        round: 1,
    }
}

/// What the authors of a landed PR say of it, as it stood at the freeze.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Told {
    pub pr: String,
    /// Its title and description.
    pub description: String,
    /// The messages of its commits as they landed, or why nobody knows them.
    pub messages: String,
}

/// What one cycle of the review of an epic reads. See the module.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub place: Place,
    /// `github` or `gitlab`, and its host.
    pub forge: String,
    pub host: String,
    pub revisions: Vec<Pinned>,
    pub gathered: Gathered,
    /// The other children that earlier cycles read, which changed no code. They can still
    /// answer a criterion.
    pub earlier: Vec<Child>,
    pub collected: Collected,
    pub left_out: Vec<LeftOut>,
    /// The inventory that [`criteria`] gives of the sources.
    pub criteria: Vec<Criterion>,
    pub later: Vec<LaterEdit>,
    /// What each landed PR says of itself, also one that an earlier cycle read: it can
    /// have been edited since. None in a snapshot of an older build.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub told: Vec<Told>,
    /// In a later cycle, the interfaces that the earlier maps have and that a change of the
    /// epic touches.
    pub touches: Vec<Interface>,
    /// The sources that not everyone can read in each project that the epic lands in, by
    /// their references: one whose readers nobody knows is among them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<String>,
    pub missing: Vec<Missing>,
}

impl Snapshot {
    #[must_use]
    pub const fn cycle(&self) -> u8 {
        match self.place.unit {
            Unit::Epic { cycle } => cycle,
            _ => 0,
        }
    }

    /// Whether all of it was read.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// What `criterion` of this demands.
    pub(super) fn demand(&self, criterion: &Criterion) -> Demand {
        let mut sources = self.gathered.sources.iter();
        let source = sources.find(|it| it.reference == criterion.source);
        let [first, last] = criterion.lines;
        let lines = source.map_or("", |it| &it.body).lines();
        let lines: Vec<&str> = (lines.skip(first.saturating_sub(1)))
            .take((last + 1).saturating_sub(first))
            .map(str::trim)
            .collect();
        let text = lines.join(" ");
        Demand {
            source: criterion.source.clone(),
            said: Digest::of(unmarked(&text).unwrap_or(&text).trim()),
        }
    }

    #[must_use]
    pub fn revision(&self, project: &str, branch: &str) -> Option<&Pinned> {
        self.revisions
            .iter()
            .find(|it| (it.project.as_str(), it.branch.as_str()) == (project, branch))
    }

    /// The files with the patches of the landed changes and of what others changed there
    /// since, as context, where `own` takes the paths of one.
    pub fn patches(&self, own: impl Fn(&[Touched]) -> bool) -> Vec<String> {
        // One whose commits nobody knows has no patch.
        let changes = (self.gathered.changes.iter())
            .filter(|it| own(&it.paths) && it.patched().is_some())
            .map(Change::patch);
        let later = self.later.iter().filter(|it| own(&it.paths));
        changes.chain(later.map(LaterEdit::patch)).collect()
    }

    /// Each path that the epic's work changed, once, with its changed lines.
    #[must_use]
    pub fn paths(&self) -> BTreeMap<&TreePath, usize> {
        let mut all = BTreeMap::new();
        for touched in self.gathered.changes.iter().flat_map(|it| &it.paths) {
            *all.entry(&touched.path).or_default() += touched.lines;
        }
        all
    }

    /// Every child that can answer a criterion.
    pub fn children(&self) -> impl Iterator<Item = &Child> {
        self.gathered.children.iter().chain(&self.earlier)
    }

    fn of_role(&self, role: Role) -> usize {
        self.gathered
            .sources
            .iter()
            .filter(|it| it.role == role)
            .count()
    }
}

impl Record for Snapshot {
    const KIND: &'static str = "epic-snapshot";
    const VERSION: u32 = 1;
    type Id = Place;

    fn id(&self) -> Place {
        self.place.clone()
    }

    fn check(&self) -> Result<(), String> {
        let Unit::Epic { .. } = self.place.unit else {
            return Err(format!("{} is no cycle of an epic's review", self.place));
        };
        let kinds = [ForgeKind::GitHub, ForgeKind::GitLab];
        if !kinds.iter().any(|kind| kind.as_str() == self.forge) {
            return Err(format!("`{}` is no forge", self.forge));
        }
        filled("the snapshot", "host", &self.host)?;
        let gathered = &self.gathered;
        // A disk may not tell upper from lower case.
        let trees = self.revisions.iter().map(|it| it.tree().to_lowercase());
        distinct("a target branch", trees)?;
        distinct("a source", gathered.sources.iter().map(|it| &it.reference))?;
        distinct("a child", self.children().map(|it| &it.name))?;
        distinct("a PR", gathered.changes.iter().map(|it| &it.pr))?;
        distinct("a carried item", gathered.carried.iter().map(|it| &it.id))?;
        distinct("what was left", gathered.leaves.iter().map(|it| &it.id))?;
        if let Some(one) = gathered.carried.iter().find(|it| it.is_leave()) {
            return Err(format!("{} was left, and nobody has to look again", one.id));
        }
        distinct(
            "a touched interface",
            self.touches.iter().map(|it| &it.name),
        )?;
        for source in &gathered.sources {
            if !is_source(&source.reference) && source.role != Role::Epic {
                return Err(format!("`{}` is no issue", source.reference));
            }
            if source.digest != Source::digest_of(&source.title, &source.body, &source.said()) {
                return Err(format!(
                    "{}: its text is not the one read",
                    source.reference
                ));
            }
        }
        if self.criteria != criteria(&gathered.sources) {
            return Err("the inventory of criteria is not that of the sources".to_owned());
        }
        for change in &gathered.changes {
            if !gathered
                .children
                .iter()
                .any(|child| child.name == change.child)
            {
                return Err(format!("{} is of no child", change.pr));
            }
            for touched in &change.paths {
                if touched.path.tree() != change.tree {
                    return Err(format!(
                        "{}: {} is in another tree",
                        change.pr, touched.path
                    ));
                }
            }
        }
        for missing in &self.missing {
            filled("what is missing", "name", &missing.what)?;
            filled(&missing.what, "reason", &missing.why)?;
        }
        if !self.is_complete() {
            return Ok(());
        }
        // All of it was read, so every listing is there whole.
        if self.of_role(Role::Epic) != 1 {
            return Err("the epic's own text is missing".to_owned());
        }
        let named = self.of_role(Role::Control) + self.of_role(Role::Reference);
        let there = Collected {
            children: self.of_role(Role::Child) + self.of_role(Role::Earlier),
            named,
        };
        if there != self.collected {
            return Err(format!(
                "it has {} children and {} named issues, and {} and {} were listed",
                there.children, there.named, self.collected.children, self.collected.named
            ));
        }
        for change in &gathered.changes {
            let pinned = self.revisions.iter().any(|it| it.tree() == change.tree);
            if change.last.is_some() && change.within.is_none() && !pinned {
                return Err(format!("{}: its target branch is not pinned", change.pr));
            }
        }
        Ok(())
    }
}
