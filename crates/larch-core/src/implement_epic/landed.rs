//! What an epic landed (#9561): for each project and target branch where it
//! stood before the epic, for each PR the commits it landed as, and what became
//! of them since.
//!
//! The session's commands write it with each landing, and the checkpoint keeps
//! it in the epic's `state` block. Two commits hold a landed patch: `before`
//! and `last`. The patch is what changed between them, so a forge that still
//! has them gives it again. [`identity`] only tells whether two patches are the
//! same. What git shows decides everything here: no title and no message is read.

use super::{
    blocks::fence_for,
    lift_carry::CarryGit,
    reformat::fenced_blocks,
    table::{
        Column, Review, StateTable, Step, StepKind, cell, declare, is_change_ref, list, list_cell,
        one_line, optional, parse_rows_by_name, project_of, reference_step, render_rows,
    },
    timeline::is_full_sha,
    unreviewed,
};
use crate::{hex_lower, redact_issue_description_outbound};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
};

const TARGETS: [&str; 5] = ["project", "branch", "start", "by", "seen"];
const LANDINGS: [&str; 15] = [
    "pr", "step", "branch", "how", "reviewed", "head", "before", "last", "sure", "within",
    "identity", "undo", "paths", "text", "left",
];
const LATER: [&str; 6] = ["project", "branch", "commit", "relation", "pr", "identity"];
const TARGET_TABLE: [Column; 5] = declare(TARGETS);
const LANDING_TABLE: [Column; 15] = declare(LANDINGS);
const LATER_TABLE: [Column; 6] = declare(LATER);

/// The most characters of a landing's path names that the record holds: a row
/// has to fit in one comment.
const NAMED_LENGTH: usize = 8_000;

/// Why a landing whose commit the target lost is unknown.
pub const LEFT_TARGET: &str = "its target branch doesn't hold the commit";

/// Why a landing that git failed on is unknown. What git said may name a path
/// of this machine, and the record may be public.
const UNREAD: &str = "its commits can't be compared";

/// One file of a patch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileChange {
    pub path: String,
    /// Its path before, for one that was renamed.
    pub from: Option<String>,
    /// Its mode before and after, `-` for no file.
    pub modes: [String; 2],
    /// Each line removed (`-…`) and added (`+…`), in order; for one that is no
    /// text, the object before and the one after.
    pub lines: Vec<String>,
}

/// The first 16 hex digits of `text`'s SHA-256.
#[must_use]
pub fn digest(text: &str) -> String {
    hex_lower(&Sha256::digest(text))[..16].to_owned()
}

/// A patch's identity: its files, modes and changed lines.
///
/// The place in the file and the lines around are left out. Two patches with one identity change the same
/// lines; it can't give a patch back. `None` for a patch that changes nothing.
#[must_use]
pub fn identity(files: &[FileChange]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut files: Vec<&FileChange> = files.iter().collect();
    files.sort_by(|one, other| one.path.cmp(&other.path));
    let mut text = String::new();
    for file in files {
        let _ = writeln!(
            text,
            "{:?} {:?} {:?} {:?}",
            file.path, file.from, file.modes, file.lines
        );
    }
    Some(digest(&text))
}

/// The `git` work of this module, in a repository that holds the commits.
pub trait LandedGit: CarryGit {
    /// What changed from the commit `from` to the commit `to`.
    ///
    /// # Errors
    /// Says why they can't be compared.
    fn changes(&self, from: &str, to: &str) -> Result<Vec<FileChange>, String>;

    /// The commits on the first-parent line of `to` that `from` doesn't
    /// reach, oldest first.
    ///
    /// # Errors
    /// Says why they can't be read.
    fn line(&self, from: &str, to: &str) -> Result<Vec<String>, String>;
}

/// How a PR's change came onto its target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum How {
    /// As one commit of its own.
    Squash,
    /// By a merge commit.
    Merge,
    /// As new commits for its own.
    Rebase,
    /// The target moved to the PR's head.
    FastForward,
    /// Not known.
    Unseen,
}

impl How {
    const ALL: [Self; 5] = [
        Self::Squash,
        Self::Merge,
        Self::Rebase,
        Self::FastForward,
        Self::Unseen,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::FastForward => "fast-forward",
            Self::Unseen => "-",
        }
    }
}

/// Whether the commits of a landing are the PR's change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Sure {
    Attributed,
    /// They are the landing, and this about them is missing.
    Partly(String),
    /// No commit can be called the PR's, for this reason.
    Unknown(String),
}

impl Sure {
    fn parse(text: &str) -> Option<Self> {
        let why = |text: &str| Some(text.to_owned()).filter(|why| !why.is_empty());
        if text == "attributed" {
            return Some(Self::Attributed);
        }
        if let Some(rest) = text.strip_prefix("partly: ") {
            return why(rest).map(Self::Partly);
        }
        text.strip_prefix("unknown: ")
            .and_then(why)
            .map(Self::Unknown)
    }
}

impl fmt::Display for Sure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Attributed => f.write_str("attributed"),
            Self::Partly(why) => write!(f, "partly: {}", one_line(why)),
            Self::Unknown(why) => write!(f, "unknown: {}", one_line(why)),
        }
    }
}

/// The paths of a landed patch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Paths {
    pub count: usize,
    /// The [`digest`] of the names in order, one a line.
    pub digest: String,
    /// The names; `None` where the record must not or can't hold them.
    pub names: Option<Vec<String>>,
}

impl Paths {
    /// The paths of `patch`, by name when `shared` and there aren't too many.
    #[must_use]
    pub fn of(patch: &[FileChange], shared: bool) -> Self {
        let paths: BTreeSet<&String> = patch
            .iter()
            .flat_map(|file| file.from.iter().chain([&file.path]))
            .collect();
        let names: Vec<String> = paths.into_iter().cloned().collect();
        // A name that the epic's description can't hold would stop its writes.
        let fits = |names: &[String]| {
            let text = listed(names);
            text.len() <= NAMED_LENGTH
                && redact_issue_description_outbound(&text).is_ok_and(|kept| kept == text)
        };
        Self {
            count: names.len(),
            digest: digest(&names.join("\n")),
            names: (shared && fits(&names)).then_some(names),
        }
    }

    fn render(&self) -> String {
        let mut text = format!("{} {}", self.count, self.digest);
        if let Some(names) = &self.names {
            text = format!("{text} {}", listed(names));
        }
        text
    }

    fn parse(text: &str) -> Option<Self> {
        let mut words = text.splitn(3, ' ');
        let count = words.next()?.parse().ok()?;
        let digest = words.next()?.to_owned();
        let names = match words.next() {
            None => None,
            Some("") => Some(Vec::new()),
            Some(names) => Some(
                names
                    .split(',')
                    .map(unescaped)
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        names
            .as_ref()
            .is_none_or(|names| names.len() == count)
            .then_some(Self {
                count,
                digest,
                names,
            })
    }
}

fn listed(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| escaped(name)).collect();
    names.join(",")
}

/// `name` without what would end its place in a list, a cell or a fence.
fn escaped(name: &str) -> String {
    let mut text = String::new();
    for character in name.chars() {
        if character.is_control() || matches!(character, '%' | ',' | '|' | '`') {
            let _ = write!(text, "%{:02X}", u32::from(character));
        } else {
            text.push(character);
        }
    }
    text
}

fn unescaped(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut name = parts.next()?.to_owned();
    for part in parts {
        let code = u8::from_str_radix(part.get(..2)?, 16).ok()?;
        name.push(char::from(code));
        name.push_str(&part[2..]);
    }
    Some(name)
}

/// A target branch that the epic changes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub project: String,
    pub branch: String,
    /// The commit it was at before the epic changed it.
    pub start: String,
    /// What saw `start`: `step <name>`, before that step started, or
    /// `landing <PR>`, the commit before that PR's.
    pub by: String,
    /// The commit up to which its later history was read.
    pub seen: String,
}

/// One PR as it landed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Landing {
    pub pr: String,
    pub step: String,
    /// The branch it merged into.
    pub branch: String,
    pub how: How,
    /// The head its review agreed to, where there is one.
    pub reviewed: Option<String>,
    /// The head that merged.
    pub head: Option<String>,
    /// The commit that its first commit was put on.
    pub before: Option<String>,
    /// The last commit it landed as. All its commits are on the line of first
    /// parents from here back to `before`, or behind it.
    pub last: Option<String>,
    pub sure: Sure,
    /// The PR that brought it onto the epic's target, inside its own change.
    pub within: Option<String>,
    /// The [`identity`] of the landed patch.
    pub identity: Option<String>,
    /// That of the patch which takes it back.
    pub undo: Option<String>,
    pub paths: Paths,
    /// The [`digest`] of the PR's title and description at the landing.
    pub text: Option<String>,
    /// What the step carries on, each `<kind>:<name>`.
    pub left: Vec<String>,
}

impl Landing {
    /// The row of `merged` before its commits are found.
    fn bare(merged: &Merged) -> Self {
        Self {
            pr: merged.pr.clone(),
            step: merged.step.clone(),
            branch: merged.branch.clone(),
            how: How::Unseen,
            reviewed: merged.reviewed.clone().filter(|id| is_full_sha(id)),
            head: Some(merged.head.clone()).filter(|id| is_full_sha(id)),
            before: None,
            last: merged.commit.clone().filter(|id| is_full_sha(id)),
            sure: Sure::Attributed,
            within: merged.outer.as_ref().map(|(pr, _)| pr.clone()),
            identity: None,
            undo: None,
            paths: Paths::of(&[], false),
            text: Some(digest(&merged.text)),
            left: merged.left.clone(),
        }
    }

    /// The project of its PR.
    #[must_use]
    pub fn project(&self) -> &str {
        project_of(&self.pr).unwrap_or_default()
    }

    /// Its two commits, unless none can be called its own.
    #[must_use]
    pub fn range(&self) -> Option<(&str, &str)> {
        if matches!(self.sure, Sure::Unknown(_)) {
            return None;
        }
        self.before.as_deref().zip(self.last.as_deref())
    }

    fn on(&self, target: (&str, &str)) -> bool {
        (self.project(), self.branch.as_str()) == target
    }

    fn check(&self) -> Result<(), String> {
        let bad = |what: &str| Err(format!("landing {}: {what}", self.pr));
        if !is_change_ref(&self.pr) || self.within.as_ref().is_some_and(|pr| !is_change_ref(pr)) {
            return bad("it names no PR");
        }
        let commits = [&self.reviewed, &self.head, &self.before, &self.last];
        if commits.into_iter().flatten().any(|id| !is_full_sha(id)) {
            return bad("a commit is no full id");
        }
        if !matches!(self.sure, Sure::Unknown(_)) && self.range().is_none() {
            return bad("it has no commits and is not unknown");
        }
        Ok(())
    }
}

/// What a later commit did to what the epic landed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Relation {
    /// It takes the whole landed patch back.
    Reverts,
    /// It makes the landed patch again.
    Reapplies,
    /// It changes a file that the epic changed.
    Edits,
}

impl Relation {
    const ALL: [Self; 3] = [Self::Reverts, Self::Reapplies, Self::Edits];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reverts => "reverts",
            Self::Reapplies => "reapplies",
            Self::Edits => "edits",
        }
    }
}

/// A commit on a target after a landing: of nobody's PR, or the last one of a
/// landing that takes back or repeats another.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Later {
    pub project: String,
    pub branch: String,
    /// Its patch is what changed from its first parent.
    pub commit: String,
    pub relation: Relation,
    /// The landing it takes back or repeats.
    pub pr: Option<String>,
    pub identity: String,
}

/// What became of a landed patch as a whole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing<'a> {
    Stands,
    Reverted(&'a str),
    Reapplied(&'a str),
}

impl fmt::Display for Standing<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stands => f.write_str("stands"),
            Self::Reverted(by) => write!(f, "reverted {by}"),
            Self::Reapplied(by) => write!(f, "reapplied {by}"),
        }
    }
}

/// What the forge says of a merged PR, and what the step knows of it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Merged {
    pub pr: String,
    pub step: String,
    pub branch: String,
    pub reviewed: Option<String>,
    pub head: String,
    /// The commit the forge calls its merge.
    pub commit: Option<String>,
    /// The base the forge recorded for its diff.
    pub base: Option<String>,
    /// The PR whose branch it merged into, with the head that has it.
    pub outer: Option<(String, String)>,
    /// The tip of the target branch.
    pub tip: String,
    pub text: String,
    pub left: Vec<String>,
    /// Whether the record may hold the names of its paths.
    pub named: bool,
}

/// The commits a PR landed as.
struct Extent {
    how: How,
    before: String,
    last: String,
    sure: Sure,
}

/// Find the commits that `merged` landed as.
///
/// # Errors
/// Says why none can be called its own.
fn extent(git: &impl LandedGit, merged: &Merged) -> Result<Extent, String> {
    let head = merged.head.as_str();
    let unread = |_: String| UNREAD.to_owned();
    let last = merged.commit.clone().filter(|id| is_full_sha(id));
    let last = last.ok_or("the forge names no commit that it landed as")?;
    let parents = git
        .parents(&last)
        .map_err(|_| format!("the commit {last} can't be read"))?;
    let on = match &merged.outer {
        Some((_, outer)) => outer,
        None => &merged.tip,
    };
    if !git.is_ancestor(&last, on).map_err(unread)? {
        return Err(LEFT_TARGET.to_owned());
    }
    if last == head {
        let unclear = "the forge names no commit that it began at";
        let base = merged.base.as_deref().ok_or(unclear)?;
        let before = git.merge_base(base, &last).map_err(unread)?;
        return if before == last {
            Err(unclear.to_owned())
        } else {
            Ok(Extent {
                how: How::FastForward,
                before,
                last,
                sure: Sure::Attributed,
            })
        };
    }
    let Some(parent) = parents.first().cloned() else {
        return Err("it landed as a commit without a parent".to_owned());
    };
    let base = git
        .merge_base(head, &parent)
        .map_err(|_| "the PR's head can't be compared with its target".to_owned())?;
    let whole = identity(&git.changes(&base, head).map_err(unread)?);
    // The PR's change, line by line or as git merges the head onto `before`.
    let gives = |before: &str| -> Result<bool, String> {
        if identity(&git.changes(before, &last)?) == whole {
            return Ok(true);
        }
        let (tree, conflicts) = git.merge_tree(before, head)?;
        Ok(conflicts.is_empty() && tree == git.tree(&last)?)
    };
    let judged = |before: &str, missing: &str| match gives(before) {
        Ok(true) => Sure::Attributed,
        Ok(false) => Sure::Partly(missing.to_owned()),
        Err(_) => Sure::Partly("its commits can't be compared with the PR's head".to_owned()),
    };
    if parents.len() > 1 {
        let sure = judged(&parent, "its merge commit is not what git makes of the PR");
        return Ok(Extent {
            how: How::Merge,
            before: parent,
            last,
            sure,
        });
    }
    let (before, count, own) =
        rebased(git, &last, &parent, (&base, head), whole.as_ref()).map_err(unread)?;
    let (how, sure) = if count == 0 {
        let sure = judged(&before, "its commit is not what git makes of the PR");
        (How::Squash, sure)
    } else {
        let missing = format!("{count} of the PR's {own} commits are found");
        let sure = judged(&before, &missing);
        // Fewer give the same tree on top of the others.
        let few = count < own && identity(&git.changes(&before, &last).map_err(unread)?) != whole;
        (How::Rebase, if few { Sure::Partly(missing) } else { sure })
    };
    Ok(Extent {
        how,
        before,
        last,
        sure,
    })
}

/// Where the PR of the commits `base..head` begins on the target when it ends
/// there with `last`, put on `parent`: the commit before it, how many of the
/// PR's commits were made anew, 0 for one commit of all, and how many it has.
fn rebased(
    git: &impl LandedGit,
    last: &str,
    parent: &str,
    (base, head): (&str, &str),
    whole: Option<&String>,
) -> Result<(String, usize, usize), String> {
    let own = git.own_commits(base, head)?;
    let of = |commit: &str, on: &str| Ok::<_, String>(identity(&git.changes(on, commit)?));
    let before = parent.to_owned();
    if own.len() < 2 || of(last, parent)?.as_ref() == whole {
        return Ok((before, 0, own.len()));
    }
    let mut left = Vec::new();
    for commit in &own {
        if let Some(on) = git.parents(commit)?.first() {
            left.extend(of(commit, on)?);
        }
    }
    let mut count = 0;
    // The last commit that isn't known to be the PR's.
    let mut at = last.to_owned();
    loop {
        let parents = git.parents(&at)?;
        let [on] = parents.as_slice() else { break };
        let found = of(&at, on)?.and_then(|id| left.iter().position(|one| *one == id));
        let Some(found) = found else { break };
        left.swap_remove(found);
        count += 1;
        at.clone_from(on);
    }
    Ok((if count == 0 { before } else { at }, count, own.len()))
}

/// All that an epic landed.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Landed {
    pub targets: Vec<Target>,
    /// In the order they were recorded.
    pub landings: Vec<Landing>,
    pub later: Vec<Later>,
}

impl Landed {
    /// The three tables, fenced.
    #[must_use]
    pub fn render(&self) -> String {
        let or_dash = |text: &Option<String>| cell(text.as_deref().unwrap_or(""));
        let targets = self.targets.iter().map(|it| {
            let cells = [&it.project, &it.branch, &it.start, &it.by, &it.seen];
            cells.map(|text| cell(text)).to_vec()
        });
        let landings = self.landings.iter().map(|it| {
            vec![
                it.pr.clone(),
                it.step.clone(),
                cell(&it.branch),
                it.how.as_str().to_owned(),
                or_dash(&it.reviewed),
                or_dash(&it.head),
                or_dash(&it.before),
                or_dash(&it.last),
                it.sure.to_string(),
                or_dash(&it.within),
                or_dash(&it.identity),
                or_dash(&it.undo),
                it.paths.render(),
                or_dash(&it.text),
                list_cell(&it.left),
            ]
        });
        let later = self.later.iter().map(|it| {
            vec![
                it.project.clone(),
                it.branch.clone(),
                it.commit.clone(),
                it.relation.as_str().to_owned(),
                or_dash(&it.pr),
                it.identity.clone(),
            ]
        });
        let mut text = String::new();
        for (name, table) in [
            ("targets.tsv", render_rows(&TARGETS, targets)),
            ("landed.tsv", render_rows(&LANDINGS, landings)),
            ("later.tsv", render_rows(&LATER, later)),
        ] {
            let fence = fence_for(&table);
            let _ = write!(text, "{fence}{name}\n{table}{fence}\n\n");
        }
        text
    }

    /// Read the tables from `content`.
    ///
    /// # Errors
    /// A table missing, there twice or malformed: a record that can't be read
    /// never says that nothing landed.
    pub fn parse(content: &str) -> Result<Self, String> {
        let rows = |name: &str, columns: &[Column]| {
            let [table] =
                fenced_blocks(content, name)
                    .try_into()
                    .map_err(|found: Vec<String>| {
                        format!(
                            "the epic's state has {} `{name}` tables, not one",
                            found.len()
                        )
                    })?;
            if table.trim().is_empty() {
                return Err(format!("the epic's `{name}` table has no header"));
            }
            parse_rows_by_name(&table, columns).map_err(|why| format!("{name}: {why}"))
        };
        let mut landed = Self::default();
        for row in rows("targets.tsv", &TARGET_TABLE)? {
            let [project, branch, start, by, seen] = exactly(row)?;
            if !is_full_sha(&start) || !is_full_sha(&seen) {
                return Err(format!(
                    "targets.tsv: {project} {branch}: a commit is no full id"
                ));
            }
            landed.targets.push(Target {
                project,
                branch,
                start,
                by,
                seen,
            });
        }
        for row in rows("landed.tsv", &LANDING_TABLE)? {
            let bad = |what: &str, text: &str| format!("landed.tsv: `{text}` is no {what}");
            let [
                pr,
                step,
                branch,
                how,
                reviewed,
                head,
                before,
                last,
                sure,
                within,
                identity,
                undo,
                paths,
                text,
                left,
            ] = exactly(row)?;
            let landing = Landing {
                pr,
                step,
                branch,
                how: How::ALL
                    .into_iter()
                    .find(|one| one.as_str() == how)
                    .ok_or_else(|| bad("way to land", &how))?,
                reviewed: optional(&reviewed),
                head: optional(&head),
                before: optional(&before),
                last: optional(&last),
                sure: Sure::parse(&sure).ok_or_else(|| bad("degree of certainty", &sure))?,
                within: optional(&within),
                identity: optional(&identity),
                undo: optional(&undo),
                paths: Paths::parse(&paths).ok_or_else(|| bad("list of paths", &paths))?,
                text: optional(&text),
                left: list(&left),
            };
            landing.check()?;
            if landed.get(&landing.pr).is_some() {
                return Err(format!("landed.tsv: {} is there twice", landing.pr));
            }
            landed.landings.push(landing);
        }
        for row in rows("later.tsv", &LATER_TABLE)? {
            let [project, branch, commit, relation, pr, identity] = exactly(row)?;
            let relation = Relation::ALL
                .into_iter()
                .find(|one| one.as_str() == relation)
                .ok_or_else(|| format!("later.tsv: `{relation}` is no relation"))?;
            let pr = optional(&pr);
            if !is_full_sha(&commit) || (relation == Relation::Edits) == pr.is_some() {
                return Err(format!("later.tsv: the row of {commit} is malformed"));
            }
            landed.later.push(Later {
                project,
                branch,
                commit,
                relation,
                pr,
                identity,
            });
        }
        Ok(landed)
    }

    #[must_use]
    pub fn get(&self, pr: &str) -> Option<&Landing> {
        self.landings.iter().find(|landing| landing.pr == pr)
    }

    #[must_use]
    pub fn target(&self, project: &str, branch: &str) -> Option<&Target> {
        self.targets
            .iter()
            .find(|target| (target.project.as_str(), target.branch.as_str()) == (project, branch))
    }

    /// Whether where a branch of `project` stood is on record.
    #[must_use]
    pub fn has_start(&self, project: &str) -> bool {
        self.targets.iter().any(|target| target.project == project)
    }

    /// Keep that `branch` of `project` stood at `commit` before `step`
    /// started. The first observation stays.
    pub fn starts(&mut self, project: &str, branch: &str, commit: &str, step: &str) {
        if self.target(project, branch).is_none() {
            self.targets.push(Target {
                project: project.to_owned(),
                branch: branch.to_owned(),
                start: commit.to_owned(),
                by: format!("step {step}"),
                seen: commit.to_owned(),
            });
        }
    }

    /// The landings that count: each change once, without those inside
    /// another's and without the unknown ones.
    pub fn counted(&self) -> impl Iterator<Item = &Landing> {
        self.landings
            .iter()
            .filter(|landing| landing.range().is_some() && landing.within.is_none())
    }

    /// What became of the patch of `pr`.
    #[must_use]
    pub fn standing(&self, pr: &str) -> Standing<'_> {
        let of_it = |later: &&Later| later.pr.as_deref() == Some(pr);
        match self.later.iter().rev().find(of_it) {
            Some(later) if later.relation == Relation::Reverts => Standing::Reverted(&later.commit),
            Some(later) => Standing::Reapplied(&later.commit),
            None => Standing::Stands,
        }
    }

    /// Record how `merged` landed, in place of an earlier record of it, and
    /// what happened on its target since the last look.
    ///
    /// # Errors
    /// Says why the target's history can't be read; the record may then be
    /// changed in part and is not to be kept.
    pub fn add(&mut self, git: &impl LandedGit, merged: &Merged) -> Result<(), String> {
        let found = extent(git, merged);
        let patch = |extent: &Extent| {
            let there = git.changes(&extent.before, &extent.last)?;
            let back = git.changes(&extent.last, &extent.before)?;
            Ok::<_, String>((there, back))
        };
        let found = found.and_then(|extent| {
            let patch = patch(&extent).map_err(|_| UNREAD.to_owned())?;
            Ok((extent, patch))
        });
        let landing = Landing::bare(merged);
        let landing = match found {
            Ok((extent, (there, back))) => Landing {
                how: extent.how,
                before: Some(extent.before),
                last: Some(extent.last),
                sure: extent.sure,
                identity: identity(&there),
                undo: identity(&back),
                paths: Paths::of(&there, merged.named),
                ..landing
            },
            Err(why) => Landing {
                sure: Sure::Unknown(why),
                ..landing
            },
        };
        let from = landing.before.clone();
        self.put(landing);
        if merged.outer.is_none() {
            self.once(git, &merged.pr, merged.named)?;
            let project = project_of(&merged.pr).unwrap_or_default().to_owned();
            let from = from.as_deref().map(|from| (merged.pr.as_str(), from));
            self.follow(git, (&project, &merged.branch), &merged.tip, from)?;
        }
        Ok(())
    }

    fn put(&mut self, landing: Landing) {
        match self.landings.iter_mut().find(|kept| kept.pr == landing.pr) {
            Some(kept) => *kept = landing,
            None => self.landings.push(landing),
        }
    }

    /// Record that no commit can be called that of `merged`, and why.
    pub fn unknown(&mut self, merged: &Merged, why: &str) {
        let sure = Sure::Unknown(why.to_owned());
        self.put(Landing {
            sure,
            ..Landing::bare(merged)
        });
    }

    /// Count each commit once where the ranges of `pr` and of another landing
    /// on its target overlap, as those of stacked PRs do.
    fn once(&mut self, git: &impl LandedGit, pr: &str, named: bool) -> Result<(), String> {
        let Some(new) = self.get(pr).cloned() else {
            return Ok(());
        };
        let others: Vec<Landing> = self
            .landings
            .iter()
            .filter(|other| {
                other.pr != pr && other.within.is_none() && other.on((new.project(), &new.branch))
            })
            .cloned()
            .collect();
        for other in others {
            for (outer, inner) in [(&new.pr, &other.pr), (&other.pr, &new.pr)] {
                self.apart(git, outer, inner, named)?;
            }
        }
        Ok(())
    }

    /// Take the landing `inner` out of that of `outer`, when it is in it: a
    /// fast-forward begins after it, and else it counts within the other.
    fn apart(
        &mut self,
        git: &impl LandedGit,
        outer: &str,
        inner: &str,
        named: bool,
    ) -> Result<(), String> {
        let at = |landed: &Self, pr: &str| landed.landings.iter().position(|it| it.pr == pr);
        let (Some(outer), Some(inner)) = (at(self, outer), at(self, inner)) else {
            return Ok(());
        };
        let (large, small) = (&self.landings[outer], &self.landings[inner]);
        let (Some((before, last)), Some((_, end))) = (large.range(), small.range()) else {
            return Ok(());
        };
        // A commit that is gone is in nothing.
        let holds = |commit: &str| git.is_ancestor(end, commit).unwrap_or(false);
        if small.within.is_some() || !holds(last) || holds(before) {
            return Ok(());
        }
        if end == last {
            // Both merged by one commit: the larger head has the other.
            let (Some(whole), Some(part)) = (&large.head, &small.head) else {
                return Ok(());
            };
            if whole == part || !git.is_ancestor(part, whole).unwrap_or(false) {
                return Ok(());
            }
        } else if large.how == How::FastForward && small.how == How::FastForward {
            let (end, last) = (end.to_owned(), last.to_owned());
            let there = git.changes(&end, &last)?;
            let undo = identity(&git.changes(&last, &end)?);
            let trimmed = &mut self.landings[outer];
            trimmed.before = Some(end);
            trimmed.identity = identity(&there);
            trimmed.undo = undo;
            trimmed.paths = Paths::of(&there, named);
            return Ok(());
        }
        let pr = large.pr.clone();
        self.landings[inner].within = Some(pr);
        Ok(())
    }

    /// Read what happened on the branch `target` up to `tip`, from the last
    /// look on, or from where the landing in `from` begins, when that is
    /// earlier. For a branch with no start on record that is its start.
    ///
    /// # Errors
    /// Says why its history can't be read.
    pub fn follow(
        &mut self,
        git: &impl LandedGit,
        target: (&str, &str),
        tip: &str,
        from: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let is = |it: &Target| (it.project.as_str(), it.branch.as_str()) == target;
        let index = match (self.targets.iter().position(is), from) {
            (Some(index), _) => index,
            (None, Some((pr, from))) => {
                self.targets.push(Target {
                    project: target.0.to_owned(),
                    branch: target.1.to_owned(),
                    start: from.to_owned(),
                    by: format!("landing {pr}"),
                    seen: from.to_owned(),
                });
                self.targets.len() - 1
            }
            (None, None) => return Ok(()),
        };
        // One that can't be read is not in the branch either.
        let holds = |commit: &str| git.is_ancestor(commit, tip).unwrap_or(false);
        let seen = self.targets[index].seen.clone();
        let mut begin = seen.clone();
        if holds(&seen) {
            if let Some((_, from)) = from
                && git.is_ancestor(from, &seen)?
            {
                from.clone_into(&mut begin);
            }
        } else {
            // The branch was moved: what it lost is no longer known to be there.
            for landing in &mut self.landings {
                if landing.on(target)
                    && landing.within.is_none()
                    && landing.range().is_some_and(|(_, last)| !holds(last))
                {
                    landing.sure = Sure::Unknown(LEFT_TARGET.to_owned());
                }
            }
            self.later.retain(|later| {
                (later.project.as_str(), later.branch.as_str()) != target || holds(&later.commit)
            });
            let start = self.targets[index].start.clone();
            let mut befores = self
                .counted()
                .filter(|landing| landing.on(target))
                .filter_map(|landing| landing.before.clone())
                .filter(|before| holds(before));
            begin = if holds(&start) {
                start
            } else {
                let mut oldest = befores.next().unwrap_or_else(|| tip.to_owned());
                for before in befores {
                    if git.is_ancestor(&before, &oldest)? {
                        oldest = before;
                    }
                }
                oldest
            };
        }
        self.read_on(git, target, &begin, tip)?;
        tip.clone_into(&mut self.targets[index].seen);
        Ok(())
    }

    /// Relate each commit of `target` from `begin` to `tip` to the landings
    /// before it.
    fn read_on(
        &mut self,
        git: &impl LandedGit,
        target: (&str, &str),
        begin: &str,
        tip: &str,
    ) -> Result<(), String> {
        let mut landings: Vec<(Landing, BTreeSet<String>)> = Vec::new();
        // The landing that each commit is of.
        let mut of: BTreeMap<String, usize> = BTreeMap::new();
        for landing in self.counted().filter(|landing| landing.on(target)) {
            let Some((before, last)) = landing.range() else {
                continue;
            };
            let paths = git.changed_paths(&git.tree(before)?, &git.tree(last)?)?;
            of.extend(
                git.line(before, last)?
                    .into_iter()
                    .map(|commit| (commit, landings.len())),
            );
            landings.push((landing.clone(), paths.into_iter().collect()));
        }
        let line = git.line(begin, tip)?;
        let place = |commit: &str| line.iter().position(|one| one == commit);
        let mut places = Vec::new();
        for (landing, _) in &landings {
            let last = landing.last.as_deref().unwrap_or_default();
            let on_line = place(last);
            let earlier = on_line.is_none() && git.is_ancestor(last, begin)?;
            places.push((last.to_owned(), on_line, earlier));
        }
        for (now, commit) in line.iter().cloned().enumerate() {
            let own = of.get(&commit).copied();
            let id = if let Some(own) = own {
                let landing = &landings[own].0;
                // A landing is one patch, at its last commit.
                if landing.last.as_ref() != Some(&commit) {
                    continue;
                }
                landing.identity.clone()
            } else {
                None
            };
            let mut before = Vec::new();
            for (at, (landing, paths)) in landings.iter().enumerate() {
                let landed = match &places[at] {
                    (_, Some(place), _) => *place < now,
                    (_, None, true) => true,
                    (last, None, false) => git.is_ancestor(last, &commit)?,
                };
                if Some(at) != own && landed {
                    before.push((landing, paths));
                }
            }
            let id = if own.is_some() {
                id
            } else {
                let Some(parent) = git.parents(&commit)?.first().cloned() else {
                    continue;
                };
                let paths = git.changed_paths(&git.tree(&parent)?, &git.tree(&commit)?)?;
                let touches =
                    |known: &BTreeSet<String>| paths.iter().any(|path| known.contains(path));
                if !before.iter().any(|(_, known)| touches(known)) {
                    continue;
                }
                identity(&git.changes(&parent, &commit)?)
            };
            let Some(id) = id else { continue };
            let mut found: Vec<(Relation, Option<String>)> = Vec::new();
            for (landing, _) in before {
                for (relation, same) in [
                    (Relation::Reverts, &landing.undo),
                    (Relation::Reapplies, &landing.identity),
                ] {
                    if same.as_ref() == Some(&id) {
                        found.push((relation, Some(landing.pr.clone())));
                    }
                }
            }
            if found.is_empty() && own.is_none() {
                found.push((Relation::Edits, None));
            }
            for (relation, pr) in found {
                let later = Later {
                    project: target.0.to_owned(),
                    branch: target.1.to_owned(),
                    commit: commit.clone(),
                    relation,
                    pr,
                    identity: id.clone(),
                };
                if !self.later.contains(&later) {
                    self.later.push(later);
                }
            }
        }
        Ok(())
    }
}

/// The patch of `landing` as git gives it now, on its target at `tip`, or in
/// the head of the PR it is within.
///
/// # Errors
/// Says what is missing of it, or that it is another patch than was recorded.
pub fn patch_of(
    git: &impl LandedGit,
    landing: &Landing,
    tip: &str,
) -> Result<Vec<FileChange>, String> {
    let (before, last) = landing.range().ok_or_else(|| landing.sure.to_string())?;
    for commit in [before, last] {
        if git.parents(commit).is_err() {
            return Err(format!("the commit {commit} can't be read"));
        }
    }
    if !git.is_ancestor(last, tip)? {
        return Err(LEFT_TARGET.to_owned());
    }
    let files = git.changes(before, last)?;
    if identity(&files) == landing.identity {
        Ok(files)
    } else {
        Err("its commits give another patch than was recorded".to_owned())
    }
}

/// The PRs of `step` that merged for the epic, by its row: all of a step that
/// landed, and those of a skill step that are read as merged.
fn merged_prs(step: &Step) -> impl Iterator<Item = &String> {
    let skill = step.kind == StepKind::Skill;
    let landed = step.state.is_landed();
    step.mr.iter().enumerate().filter_map(move |(at, pr)| {
        let state = step.head.get(at).map(String::as_str);
        let merged = if skill {
            state == Some("merged")
        } else {
            landed
        };
        merged.then_some(pr)
    })
}

/// The steps' merged PRs without a record, each with its step.
#[must_use]
pub fn owed(table: &StateTable, landed: &Landed) -> Vec<(String, String)> {
    let mut owed: Vec<(String, String)> = Vec::new();
    for step in &table.steps {
        for pr in merged_prs(step) {
            if landed.get(pr).is_none() && !owed.iter().any(|(_, known)| known == pr) {
                owed.push((step.name.clone(), pr.clone()));
            }
        }
    }
    owed
}

/// Refuse to start `step` before the records it builds on are there: where its
/// project stood, and how the steps it waits for landed.
///
/// # Errors
/// That refusal, naming what is missing.
pub fn check_start(table: &StateTable, landed: &Landed, step: &Step) -> Result<(), String> {
    if let Some(project) = step.issue.as_deref().and_then(project_of)
        && !landed.has_start(project)
    {
        return Err(format!(
            "step {} is not started: where {project} stands is not on record yet",
            step.name
        ));
    }
    let waits = |name: &str| {
        let items = step.blocked_by.iter().chain(&step.merge_after);
        items.into_iter().any(|item| reference_step(item).0 == name)
    };
    match owed(table, landed)
        .into_iter()
        .find(|(name, _)| waits(name))
    {
        Some((name, pr)) => Err(format!(
            "step {} is not started: how {pr} of step {name} landed is not on record yet",
            step.name
        )),
        None => Ok(()),
    }
}

/// What `step` carries on to the review of the whole epic, by its row.
///
/// It is a merge that the operator accepted unread (`unread:<question>`), and how many
/// findings stayed open past the cap (`capped:<n>`), were settled by the owner
/// alone (`alone:<n>`) or were disputed to the end (`disputed:review`).
#[must_use]
pub fn left(step: &Step) -> Vec<String> {
    let mut left: Vec<String> = unreviewed::of(step)
        .map(|entry| format!("unread:{}", entry.question))
        .collect();
    if step.review == Review::Disputed {
        left.push("disputed:review".to_owned());
    }
    for (kind, count) in [
        ("capped", step.capped),
        ("alone", step.decided_alone.unwrap_or_default()),
    ] {
        if count > 0 {
            left.push(format!("{kind}:{count}"));
        }
    }
    left
}

fn exactly<const N: usize>(row: Vec<String>) -> Result<[String; N], String> {
    row.try_into()
        .map_err(|row: Vec<String>| format!("a row has {} cells, not {N}", row.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789012345678901234567890123456789";

    fn landing() -> Landing {
        let patch = [FileChange {
            path: "a, `b`|%\t.txt".to_owned(),
            from: Some("old".to_owned()),
            ..FileChange::default()
        }];
        let merged = Merged {
            pr: "a/app#7".to_owned(),
            step: "s1".to_owned(),
            branch: "main".to_owned(),
            head: SHA.to_owned(),
            commit: Some(SHA.to_owned()),
            left: vec!["capped:2".to_owned()],
            ..Merged::default()
        };
        Landing {
            how: How::Squash,
            before: Some(SHA.to_owned()),
            sure: Sure::Partly("its\tcommit".to_owned()),
            identity: identity(&patch),
            paths: Paths::of(&patch, true),
            ..Landing::bare(&merged)
        }
    }

    #[test]
    fn a_record_reads_back_and_a_damaged_one_is_refused() {
        let mut landed = Landed::default();
        assert_eq!(Landed::parse(&landed.render()), Ok(landed.clone()));
        landed.starts("a/app", "main", SHA, "s1");
        landed.starts("a/app", "main", "f", "s2");
        landed.landings.push(landing());
        let text = landed.render();
        let read = Landed::parse(&text).expect("a record");
        assert_eq!(read.targets, landed.targets);
        assert_eq!(read.landings[0].paths, landed.landings[0].paths);
        assert_eq!(read.landings[0].sure, Sure::Partly("its commit".to_owned()));
        assert_eq!(read.render(), text);
        for (from, to) in [
            ("landed.tsv", "other.tsv"),
            ("\tsquash\t", "\tsomehow\t"),
            ("\tpartly: ", "\tlikely: "),
            ("a/app#7", "seven"),
            (SHA, "0123"),
        ] {
            assert!(Landed::parse(&text.replace(from, to)).is_err(), "{to}");
        }
        landed.landings.push(landing());
        let why = Landed::parse(&landed.render()).expect_err("twice");
        assert!(why.contains("twice"), "{why}");
    }

    #[test]
    fn what_a_step_carries_on_is_named() {
        let mut step = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        assert_eq!(left(&step), Vec::<String>::new());
        step.review = Review::Disputed;
        step.capped = 2;
        step.decided_alone = Some(1);
        assert_eq!(left(&step), ["disputed:review", "capped:2", "alone:1"]);
    }
}
