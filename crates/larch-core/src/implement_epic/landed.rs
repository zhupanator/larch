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
    deciding, elsewhere,
    handback::recording::is_count_unknown,
    lift_carry::CarryGit,
    reformat::fenced_blocks,
    remainder_record,
    table::{
        Column, Review, StateTable, Step, StepKind, cell, declare, is_change_ref, list, list_cell,
        one_line, optional, parse_rows_by_name, project_of, reference_step, render_rows,
    },
    timeline::is_full_sha,
    unreviewed, withheld_words,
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

    /// The files that differ between two commits, each side of a rename.
    ///
    /// # Errors
    /// Says why they can't be compared.
    fn files(&self, from: &str, to: &str) -> Result<Vec<String>, String>;

    /// Who wrote `commit` and when, which a rebase keeps, and who made it a
    /// commit, as git has them.
    ///
    /// # Errors
    /// Says why they can't be read.
    fn signed(&self, commit: &str) -> Result<[String; 2], String>;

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
    /// `landing <PR>`, the commit before that PR's. A step that started after
    /// such a landing follows it: `landing <PR>, step <name>`.
    pub by: String,
    /// The commit up to which its later history was read.
    pub seen: String,
}

impl Target {
    /// The first step that started since the branch has a row.
    fn step(&self) -> Option<&str> {
        let (_, name) = self.by.split_once("step ")?;
        Some(name)
    }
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
            text: Some(&merged.text)
                .filter(|it| !it.is_empty())
                .map(|it| digest(it)),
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

    /// Whether [`Self::range`] has all that it landed. Commits of a rebase that were not
    /// found can lie before it, and one of which none was found looks like a squash.
    #[must_use]
    pub fn is_whole(&self) -> bool {
        match self.sure {
            Sure::Attributed => true,
            Sure::Partly(_) => self.how == How::Merge,
            Sure::Unknown(_) => false,
        }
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
    /// Its own branch, when that is one of its target's project.
    pub source: Option<String>,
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
    let (before, missing) =
        rebased(git, &last, &parent, (&base, head), whole.as_ref()).map_err(unread)?;
    let (how, sure) = match missing {
        None => {
            let sure = judged(&before, "its commit is not what git makes of the PR");
            (How::Squash, sure)
        }
        // Without them git may still make the same tree, where another has
        // brought them.
        Some(missing) if missing > 0 => {
            let why = format!("{missing} of the PR's commits are not found");
            (How::Rebase, Sure::Partly(why))
        }
        Some(_) => {
            let sure = judged(&before, "its commits are not what git makes of the PR");
            (How::Rebase, sure)
        }
    };
    Ok(Extent {
        how,
        before,
        last,
        sure,
    })
}

/// Where the PR of the commits `base..head` begins on the target when it ends
/// there with `last`, put on `parent`: the commit before it, and how many of
/// the PR's commits are missing among those made anew, `None` where one commit
/// holds all of them.
fn rebased(
    git: &impl LandedGit,
    last: &str,
    parent: &str,
    (base, head): (&str, &str),
    whole: Option<&String>,
) -> Result<(String, Option<usize>), String> {
    let of = |commit: &str, on: &str| Ok::<_, String>(identity(&git.changes(on, commit)?));
    let made = |commit: &str, on: &str| {
        let id = of(commit, on)?;
        id.map(|id| Ok::<_, String>((id, git.signed(commit)?[0].clone())))
            .transpose()
    };
    let own = git.own_commits(base, head)?;
    let mut before = parent.to_owned();
    if own.len() < 2 || of(last, parent)?.as_ref() == whole {
        return Ok((before, None));
    }
    let mut left = Vec::new();
    for commit in &own {
        if let Some(on) = git.parents(commit)?.first() {
            left.extend(made(commit, on)?);
        }
    }
    let mut take = |commit: &str, on: &str| {
        let found = made(commit, on)?.and_then(|it| left.iter().position(|one| *one == it));
        Ok::<_, String>(found.map(|at| left.swap_remove(at)).is_some())
    };
    // The forge names the last one, also where it is not as it was.
    let mut anew = take(last, parent)?;
    let [_, by] = git.signed(last)?;
    while let [on] = git.parents(&before)?.as_slice() {
        // One merge makes all of them. The same lines that another brought
        // have another author, or were made a commit by somebody else.
        if git.signed(&before)?[1] != by || !take(&before, on)? {
            break;
        }
        anew = true;
        before.clone_from(on);
    }
    Ok((before, anew.then_some(left.len())))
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

    /// The landing that brought `pr` onto the epic's target: its own, or that of the PR
    /// that it came in with.
    #[must_use]
    pub fn outermost(&self, pr: &str) -> Option<&Landing> {
        let mut landing = self.get(pr)?;
        while let Some(outer) = &landing.within {
            landing = self.get(outer)?;
        }
        Some(landing)
    }

    #[must_use]
    pub fn target(&self, project: &str, branch: &str) -> Option<&Target> {
        self.targets
            .iter()
            .find(|target| (target.project.as_str(), target.branch.as_str()) == (project, branch))
    }

    /// Whether a look at the default branch of `project` is on record, from
    /// before a step of it started.
    #[must_use]
    pub fn has_start(&self, project: &str) -> bool {
        let mut targets = self.targets.iter();
        targets.any(|target| target.project == project && target.step().is_some())
    }

    /// Keep that `branch` of `project` stood at `commit` before `step`
    /// started. An earlier observation stays, and so does the commit before an
    /// earlier landing.
    pub fn starts(&mut self, project: &str, branch: &str, commit: &str, step: &str) {
        let is = |it: &&mut Target| (it.project.as_str(), it.branch.as_str()) == (project, branch);
        match self.targets.iter_mut().find(is) {
            None => self.targets.push(Target {
                project: project.to_owned(),
                branch: branch.to_owned(),
                start: commit.to_owned(),
                by: format!("step {step}"),
                seen: commit.to_owned(),
            }),
            Some(target) if target.step().is_none() => {
                target.by = format!("{}, step {step}", target.by);
            }
            Some(_) => {}
        }
    }

    /// Call the branch `from` of `project` `to` in each table. Of two targets
    /// that are one then, the one recorded first stays with what came later
    /// there: the next look finds the rest again.
    pub fn rename_branch(&mut self, project: &str, from: &str, to: &str) {
        let at = |branch: &str| {
            let is = |it: &Target| it.project == project && it.branch == branch;
            self.targets.iter().position(is)
        };
        if let (Some(one), Some(other)) = (at(from), at(to))
            && one != other
        {
            let twice = if one < other { to } else { from };
            self.targets.remove(one.max(other));
            self.later
                .retain(|it| it.project != project || it.branch != twice);
        }
        let targets = self.targets.iter_mut();
        let landings = self.landings.iter_mut();
        let later = self.later.iter_mut();
        let branches = targets
            .map(|it| (it.project.clone(), &mut it.branch))
            .chain(landings.map(|it| (it.project().to_owned(), &mut it.branch)))
            .chain(later.map(|it| (it.project.clone(), &mut it.branch)));
        for (_, branch) in branches.filter(|(of, branch)| of == project && *branch == from) {
            to.clone_into(branch);
        }
    }

    /// Give the withheld branches their names where `other`, a record of the
    /// same epic, has them: by a landing on them, or by where they stood.
    pub fn name_by(&mut self, other: &Self) {
        for (project, withheld) in withheld_words::branches(self) {
            let landed = self.landings.iter().filter(|it| it.branch == withheld);
            let landed = landed
                .filter(|it| it.project() == project)
                .filter_map(|it| other.get(&it.pr).map(|it| &it.branch));
            let started = self.targets.iter().filter(|it| it.branch == withheld);
            let started = started.filter(|it| it.project == project).flat_map(|own| {
                let same = |it: &&Target| (&it.project, &it.start) == (&own.project, &own.start);
                other.targets.iter().filter(same).map(|it| &it.branch)
            });
            let name = landed
                .chain(started)
                .find(|name| !matches!(name.as_str(), "" | "-") && !withheld_words::is_branch(name))
                .cloned();
            if let Some(name) = name {
                self.rename_branch(&project, &withheld, &name);
            }
        }
    }

    /// Take over from `other`, the record of an earlier run of the same epic,
    /// the rows that this one lacks: a run can end before it is kept. Where it
    /// brings a landing it looked at the branch last, so what came later there
    /// is taken from it too.
    pub fn adopt(&mut self, mut other: Self) {
        self.name_by(&other);
        other.name_by(self);
        let key = |target: &Target| (target.project.clone(), target.branch.clone());
        let mut newer = BTreeSet::new();
        for landing in other.landings {
            if self.get(&landing.pr).is_none() {
                newer.insert((landing.project().to_owned(), landing.branch.clone()));
                self.landings.push(landing);
            }
        }
        for target in other.targets {
            let at = self.targets.iter().position(|it| key(it) == key(&target));
            match at {
                None => {
                    newer.insert(key(&target));
                    self.targets.push(target);
                }
                Some(at) if newer.contains(&key(&target)) => self.targets[at].seen = target.seen,
                Some(_) => {}
            }
        }
        let new = |it: &Later| newer.contains(&(it.project.clone(), it.branch.clone()));
        self.later.retain(|it| !new(it));
        self.later.extend(other.later.into_iter().filter(new));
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

    /// Record how each of `merged`, PRs of one target or of one outer PR,
    /// landed, and what happened on the target since the last look. A landing
    /// on record keeps its commits and its patch as they were: only how sure
    /// it is can change. Gives a line for what differs from its record.
    ///
    /// # Errors
    /// Says why the target's history can't be read; the record may then be
    /// changed in part and is not to be kept.
    pub fn add(&mut self, git: &impl LandedGit, merged: &[&Merged]) -> Result<Vec<String>, String> {
        let mut changed = Vec::new();
        for one in merged {
            changed.extend(self.place(git, one));
        }
        for one in merged {
            self.enclose(git, one);
        }
        let on_target = || merged.iter().filter(|one| one.outer.is_none());
        for one in on_target() {
            self.once(git, &one.pr, one.named)?;
        }
        let Some(first) = on_target().next() else {
            return Ok(changed);
        };
        let project = project_of(&first.pr).unwrap_or_default();
        let begins: Vec<(String, String)> = on_target()
            .filter_map(|one| Some((one.pr.clone(), self.get(&one.pr)?.range()?.0.to_owned())))
            .collect();
        self.follow(git, (project, &first.branch), &first.tip, &begins)?;
        Ok(changed)
    }

    /// Record the commits that `merged` landed as.
    fn place(&mut self, git: &impl LandedGit, merged: &Merged) -> Option<String> {
        let patch = |extent: &Extent| {
            let there = git.changes(&extent.before, &extent.last)?;
            let back = git.changes(&extent.last, &extent.before)?;
            Ok::<_, String>((there, back))
        };
        let found = extent(git, merged).and_then(|extent| {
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
        self.put(landing)
    }

    /// Keep `now`, or what it tells of the landing that is on record: a line
    /// for what differs.
    fn put(&mut self, now: Landing) -> Option<String> {
        if let Some(withheld) = (self.get(&now.pr).map(|kept| kept.branch.clone()))
            .filter(|branch| withheld_words::is_branch(branch))
            && !matches!(now.branch.as_str(), "" | "-")
        {
            self.rename_branch(now.project(), &withheld, &now.branch);
        }
        // The ranges on one target tell that a PR is in another there. Only the forge tells
        // it of a PR into another's branch, and it can have said less before.
        let stacked = self.get(&now.pr).and_then(|kept| kept.within.as_deref());
        let stacked = stacked.and_then(|outer| self.get(outer));
        let stacked = stacked.is_some_and(|outer| outer.on((now.project(), &now.branch)));
        let Some(kept) = self.landings.iter_mut().find(|kept| kept.pr == now.pr) else {
            self.landings.push(now);
            return None;
        };
        // One fast-forward begins after another that was recorded later.
        let forward = [kept.how, now.how] == [How::FastForward; 2];
        let known = kept.before.is_some();
        // A first record may lack any of its commits.
        let same = (kept.last.is_none() || kept.last == now.last)
            && (forward || !known || kept.before == now.before);
        let gone = now.before.is_none();
        let sure = if !gone && !same {
            Sure::Unknown("the forge shows it as other commits".to_owned())
        } else {
            now.sure.clone()
        };
        let differs = [
            ("commits", !gone && !same),
            (
                "head",
                kept.head.is_some() && now.head.is_some() && kept.head != now.head,
            ),
            (
                "text",
                kept.text.is_some() && now.text.is_some() && kept.text != now.text,
            ),
            ("certainty", kept.sure != sure),
            (
                "outer PR",
                !stacked && kept.within.is_some() && kept.within != now.within,
            ),
        ];
        let differs: Vec<&str> = differs
            .into_iter()
            .filter_map(|(name, differs)| differs.then_some(name))
            .collect();
        if !stacked {
            kept.within = now.within;
        }
        kept.reviewed = kept.reviewed.take().or(now.reviewed);
        kept.head = kept.head.take().or(now.head);
        kept.last = kept.last.take().or(now.last);
        kept.text = kept.text.take().or(now.text);
        if !known && same {
            kept.how = now.how;
            kept.before = now.before;
            kept.identity = now.identity;
            kept.undo = now.undo;
            kept.paths = now.paths;
        }
        if matches!(kept.branch.as_str(), "" | "-") {
            kept.branch = now.branch;
        }
        kept.sure = sure;
        (!differs.is_empty()).then(|| format!("changed {}: its {}", kept.pr, differs.join(", ")))
    }

    /// Record that no commit can be called that of `merged`, and why. Gives a
    /// line where that differs from its record.
    pub fn unknown(&mut self, merged: &Merged, why: &str) -> Option<String> {
        let sure = Sure::Unknown(why.to_owned());
        self.put(Landing {
            before: None,
            sure,
            ..Landing::bare(merged)
        })
    }

    /// Count within `merged` the landings on its own branch: they were recorded
    /// before the forge or the epic's table showed that PR.
    fn enclose(&mut self, git: &impl LandedGit, merged: &Merged) {
        let project = project_of(&merged.pr).unwrap_or_default();
        let Some(source) = merged.source.as_deref() else {
            return;
        };
        let source = (project, source);
        for inner in &mut self.landings {
            let last = inner.range().map(|(_, last)| last);
            // A commit that is gone is in nothing.
            let held = last.is_some_and(|it| git.is_ancestor(it, &merged.head).unwrap_or(false));
            if inner.pr != merged.pr && inner.within.is_none() && inner.on(source) && held {
                inner.within = Some(merged.pr.clone());
            }
        }
        // The epic's target is the one of the outer PR.
        if !self.counted().any(|landing| landing.on(source)) {
            let on = |it: (&String, &String)| (it.0.as_str(), it.1.as_str()) == source;
            self.targets
                .retain(|it| it.step().is_some() || !on((&it.project, &it.branch)));
            self.later.retain(|it| !on((&it.project, &it.branch)));
        }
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
    /// look on, or from where the first of the landings in `begins` does, when
    /// that is earlier. For a branch with no start on record that is its start.
    ///
    /// # Errors
    /// Says why its history can't be read.
    fn follow(
        &mut self,
        git: &impl LandedGit,
        target: (&str, &str),
        tip: &str,
        begins: &[(String, String)],
    ) -> Result<(), String> {
        let mut from: Option<(&str, &str)> = None;
        for (pr, begin) in begins {
            let earlier = match from {
                Some((_, first)) => git.is_ancestor(begin, first)?,
                None => true,
            };
            if earlier {
                from = Some((pr, begin));
            }
        }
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
        // An earlier landing recorded after a later one began before it.
        let kept = &mut self.targets[index];
        if let Some((pr, from)) = from
            && let Some(rest) = kept.by.strip_prefix("landing ")
            && kept.start != from
            && git.is_ancestor(from, &kept.start).unwrap_or(false)
        {
            let step = rest.split_once(", ").map(|(_, step)| step);
            kept.by = step.map_or_else(
                || format!("landing {pr}"),
                |step| format!("landing {pr}, {step}"),
            );
            from.clone_into(&mut kept.start);
        }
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
            let paths = git.files(before, last)?;
            of.extend(
                git.line(before, last)?
                    .into_iter()
                    .map(|commit| (commit, landings.len())),
            );
            landings.push((landing.clone(), paths.into_iter().collect()));
        }
        let line = git.line(begin, tip)?;
        // They are told anew: a commit may be of a landing recorded since.
        self.later.retain(|later| {
            (later.project.as_str(), later.branch.as_str()) != target
                || !line.contains(&later.commit)
        });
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
                let paths = git.files(&parent, &commit)?;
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
                self.later.push(later);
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
pub fn merged_prs(step: &Step) -> impl Iterator<Item = &String> {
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

/// The projects that `step` of `epic` can change, as far as `table` tells.
///
/// It is that of its issue. A skill opens PRs where it sees fit, so for its step it is each
/// project of the epic's steps and PRs, and that of the epic itself.
#[must_use]
pub fn projects<'a>(epic: &'a str, table: &'a StateTable, step: &'a Step) -> BTreeSet<&'a str> {
    if step.kind != StepKind::Skill {
        return step
            .issue
            .as_deref()
            .and_then(project_of)
            .into_iter()
            .collect();
    }
    let named = table
        .steps
        .iter()
        .flat_map(|step| step.issue.iter().chain(&step.mr));
    named
        .map(String::as_str)
        .chain([epic])
        .filter_map(project_of)
        .collect()
}

/// Refuse to start `step` before the records it builds on are there: where its
/// projects stood, and how the steps it waits for landed.
///
/// # Errors
/// That refusal, naming what is missing.
pub fn check_start(
    epic: &str,
    table: &StateTable,
    landed: &Landed,
    step: &Step,
) -> Result<(), String> {
    if let Some(project) = projects(epic, table, step)
        .into_iter()
        .find(|project| !landed.has_start(project))
    {
        return Err(format!(
            "step {} is not started: where {project} stands is not on record yet",
            step.name
        ));
    }
    // A `merge_after` holds the merge, never the start.
    let waits = |name: &str| {
        let mut items = step.blocked_by.iter();
        items.any(|item| reference_step(item).0 == name)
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

/// How each name in [`Landing::left`] begins.
pub const LEFT_UNREAD: &str = "unread:";
pub const LEFT_DISPUTED: &str = "disputed:";
pub const LEFT_CAPPED: &str = "capped:";
pub const LEFT_ALONE: &str = "alone:";
pub const LEFT_REMAINDER: &str = "remainder:";

/// What `step` carries on to the review of the whole epic, by its row.
///
/// It is a merge that nobody read, which the operator accepted or this review still
/// reads (`unread:<question>`), and how many
/// findings stayed open past the cap (`capped:<n>`), were settled by the owner
/// alone (`alone:<n>`) or were disputed to the end (`disputed:review`). A count
/// that a hand-back couldn't tell adds `capped:unknown` or `alone:unknown`.
/// Under protocol 3 it is also the file that says all this, with its digest
/// (`remainder:<file>:<digest>[+<digest>...]`), one that says `none` too.
#[must_use]
pub fn left(step: &Step) -> Vec<String> {
    let mut left: Vec<String> = unreviewed::of(step)
        .map(|entry| format!("{LEFT_UNREAD}{}", entry.question))
        .chain(elsewhere::unread(&step.note).map(|question| format!("{LEFT_UNREAD}{question}")))
        .collect();
    if step.review == Review::Disputed {
        left.push(format!("{LEFT_DISPUTED}review"));
    }
    let alone = deciding::alone(step);
    for (kind, name, count) in [
        (LEFT_CAPPED, "capped", step.capped),
        (LEFT_ALONE, "decided_alone", alone),
    ] {
        if count > 0 {
            left.push(format!("{kind}{count}"));
        }
        if is_count_unknown(step, name) {
            left.push(format!("{kind}unknown"));
        }
    }
    if let Some(named) = remainder_record::of(step) {
        left.push(format!("{LEFT_REMAINDER}{}", named.reference()));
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
    use crate::implement_epic::{
        elsewhere::{Elsewhere, later},
        lift::with_note,
        table::{StepKind, StepState},
    };

    /// What nobody read, and what the run decided by itself, is open for the epic's final
    /// review (#10679).
    #[test]
    fn what_a_run_left_or_decided_alone_is_for_the_final_review() {
        let mut step = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        let merged = format!("a/app#7 merged at {SHA}, not at {}", SHA.replace('0', "a"));
        let merge = Elsewhere::blocked(&merged, "").expect("another head");
        assert_eq!(left(&step), Vec::<String>::new());
        let settled = Elsewhere {
            standing: later("q3"),
            ..merge
        };
        step.note = settled.noted(&step.note);
        for n in 0..5 {
            let said = ("Which?", "the first", "the plan");
            let had = deciding::entries(&step.note);
            let entry = deciding::entry(had, &format!("(q{n})"), said);
            step.note = with_note(&step.note, &entry.expect("a new one"));
        }
        assert_eq!(left(&step), ["unread:q3", "alone:5"]);
    }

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
        let digest = "ab".repeat(32);
        let named = remainder_record::Named {
            round: 3,
            digests: vec![digest.clone()],
        };
        let mut agreed = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        agreed.note = remainder_record::noted("a note; of two parts", &named);
        assert_eq!(
            left(&agreed),
            [format!("remainder:review-remainder-3.md:{digest}")]
        );
        // A file in parts is one entry of the table's list.
        agreed.capped = 2;
        agreed.note = remainder_record::noted(
            "",
            &remainder_record::Named {
                round: 3,
                digests: vec![digest; 3],
            },
        );
        let mut landed = Landed::default();
        landed.landings.push(Landing {
            left: left(&agreed),
            ..landing()
        });
        let read = Landed::parse(&landed.render()).expect("a record");
        assert_eq!(read.landings[0].left, left(&agreed));
        assert_eq!(read.landings[0].left.len(), 2);
    }

    /// Commits in memory: each has its files, and who wrote and made it.
    #[derive(Default)]
    struct Repo(BTreeMap<String, Made>);

    #[derive(Clone, Default)]
    struct Made {
        parents: Vec<String>,
        files: BTreeMap<String, String>,
        by: [String; 2],
    }

    fn id(name: &str) -> String {
        hex_lower(&Sha256::digest(name))[..40].to_owned()
    }

    impl Repo {
        /// A commit `name` on `parent` that sets `files`, by `author` and
        /// made by `maker`. Its id.
        fn on(
            &mut self,
            parent: &str,
            name: &str,
            by: [&str; 2],
            files: &[(&str, &str)],
        ) -> String {
            let mut made = Made {
                parents: self
                    .0
                    .get_key_value(parent)
                    .map(|(id, _)| id.clone())
                    .into_iter()
                    .collect(),
                files: self.held(parent),
                by: by.map(str::to_owned),
            };
            for (path, text) in files {
                made.files.insert((*path).to_owned(), (*text).to_owned());
            }
            self.0.insert(id(name), made);
            id(name)
        }

        fn held(&self, commit: &str) -> BTreeMap<String, String> {
            self.0.get(commit).map_or_default(|made| made.files.clone())
        }

        fn made(&self, commit: &str) -> Result<&Made, String> {
            self.0.get(commit).ok_or_else(|| format!("no {commit}"))
        }

        fn history(&self, commit: &str) -> Vec<String> {
            let mut all = vec![commit.to_owned()];
            let mut at = 0;
            while let Some(one) = all.get(at) {
                let parents = self.0[one].parents.clone();
                all.extend(parents);
                at += 1;
            }
            all
        }
    }

    impl CarryGit for Repo {
        fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
            let other = self.history(right);
            let mut all = self.history(left).into_iter();
            all.find(|it| other.contains(it))
                .ok_or_else(|| "none".to_owned())
        }
        fn parents(&self, commit: &str) -> Result<Vec<String>, String> {
            Ok(self.made(commit)?.parents.clone())
        }
        fn tree(&self, commit: &str) -> Result<String, String> {
            Ok(digest(&format!("{:?}", self.made(commit)?.files)))
        }
        fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
            self.made(ancestor)?;
            self.made(descendant)?;
            Ok(self.history(descendant).iter().any(|it| it == ancestor))
        }
        fn own_commits(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
            let known = self.history(base);
            let mut own = self.history(head);
            own.retain(|it| !known.contains(it));
            Ok(own)
        }
        fn range_diff(&self, _: &str, _: &str, _: &str, _: &str) -> Result<String, String> {
            Err("not asked here".to_owned())
        }
        fn merge_tree(&self, first: &str, second: &str) -> Result<(String, Vec<String>), String> {
            let base = self.held(&self.merge_base(first, second)?);
            let mut files = self.held(first);
            for (path, text) in self.held(second) {
                if base.get(&path) != Some(&text) {
                    files.insert(path, text);
                }
            }
            Ok((digest(&format!("{files:?}")), Vec::new()))
        }
        fn changed_paths(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
            Err("not asked here".to_owned())
        }
    }

    impl LandedGit for Repo {
        fn changes(&self, from: &str, to: &str) -> Result<Vec<FileChange>, String> {
            let (old, new) = (self.held(from), self.held(to));
            let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
            let line = |sign: char, text: Option<&String>| text.map(|it| format!("{sign}{it}"));
            let differs = paths
                .into_iter()
                .filter(|path| old.get(*path) != new.get(*path));
            Ok(differs
                .map(|path| FileChange {
                    path: path.clone(),
                    lines: [line('-', old.get(path)), line('+', new.get(path))]
                        .into_iter()
                        .flatten()
                        .collect(),
                    ..FileChange::default()
                })
                .collect())
        }
        fn files(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
            let changes = self.changes(from, to)?;
            Ok(changes.into_iter().map(|file| file.path).collect())
        }
        fn signed(&self, commit: &str) -> Result<[String; 2], String> {
            Ok(self.made(commit)?.by.clone())
        }
        fn line(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
            let known = self.history(from);
            let mut line = Vec::new();
            let mut at = Some(to.to_owned());
            while let Some(commit) = at.filter(|it| !known.contains(it)) {
                at = self.made(&commit)?.parents.first().cloned();
                line.push(commit);
            }
            line.reverse();
            Ok(line)
        }
    }

    const EPIC: [&str; 2] = ["owner at 1", "owner"];

    fn merged(number: u32, head: &str, commit: &str, tip: &str) -> Merged {
        Merged {
            pr: format!("a/app#{number}"),
            step: format!("s{number}"),
            branch: "main".to_owned(),
            head: head.to_owned(),
            commit: Some(commit.to_owned()),
            tip: tip.to_owned(),
            text: "text".to_owned(),
            ..Merged::default()
        }
    }

    /// The epic's lines are those that begin with `e`. Each way in has other
    /// people's commits around it. Gives the steps, what the forge says of
    /// their PRs, and the target's tip.
    fn every_way(repo: &mut Repo) -> (Vec<Step>, Vec<Merged>) {
        let mut tip = repo.on("", "base", EPIC, &[("o", "0")]);
        let mut steps = Vec::new();
        let mut prs = Vec::new();
        let mut step = |name: &str, kind, prs: &[u32]| {
            let mut step = Step::new(name, kind, Some("a/app#90"));
            step.state = StepState::Merged;
            step.mr = prs.iter().map(|pr| format!("a/app#{pr}")).collect();
            let head = if kind == StepKind::Skill {
                "merged"
            } else {
                "-"
            };
            step.head = prs.iter().map(|_| head.to_owned()).collect();
            steps.push(step);
        };
        let other = |repo: &mut Repo, tip: &str, text: &str| {
            repo.on(
                tip,
                &format!("other {text}"),
                ["other", "other"],
                &[("o", text)],
            )
        };

        // A squash of two commits, with another's commit after its base.
        let head = repo.on(&tip, "1a", EPIC, &[("s", "e1")]);
        let head = repo.on(&head, "1b", EPIC, &[("t", "e2")]);
        tip = other(repo, &tip, "1");
        tip = repo.on(&tip, "1", EPIC, &[("s", "e1"), ("t", "e2")]);
        prs.push(merged(1, &head, &tip, ""));
        step("squash", StepKind::Issue, &[1]);

        // A merge commit.
        let head = repo.on(&tip, "2a", EPIC, &[("m", "e3")]);
        tip = other(repo, &tip, "2");
        tip = repo.on(&tip, "2", EPIC, &[("m", "e3")]);
        let made = repo.0.get_mut(&tip).expect("the merge");
        made.parents.push(head.clone());
        prs.push(merged(2, &head, &tip, ""));
        step("merge", StepKind::Issue, &[2]);

        // A rebase of two commits.
        let head = repo.on(&tip, "3a", EPIC, &[("r", "e4")]);
        let head = repo.on(&head, "3b", EPIC, &[("q", "e5")]);
        tip = other(repo, &tip, "3");
        tip = repo.on(&tip, "3a anew", EPIC, &[("r", "e4")]);
        tip = repo.on(&tip, "3b anew", EPIC, &[("q", "e5")]);
        prs.push(merged(3, &head, &tip, ""));
        step("rebase", StepKind::Issue, &[3]);

        // A stack: 5 goes into the branch of 4.
        let outer = repo.on(&tip, "4a", EPIC, &[("u", "e6")]);
        let own = repo.on(&outer, "5a", EPIC, &[("v", "e7")]);
        let inner = repo.on(&outer, "5", EPIC, &[("v", "e7")]);
        tip = other(repo, &tip, "4");
        tip = repo.on(&tip, "4", EPIC, &[("u", "e6"), ("v", "e7")]);
        prs.push(merged(4, &inner, &tip, ""));
        prs.push(Merged {
            branch: "b4".to_owned(),
            outer: Some(("a/app#4".to_owned(), inner.clone())),
            ..merged(5, &own, &inner, "")
        });
        step("stack", StepKind::Issue, &[4, 5]);

        // Done before by another's PR.
        tip = repo.on(&tip, "6", ["other", "other"], &[("d", "done")]);
        step("done", StepKind::Issue, &[]);

        // A skill's own PR, a reformat, and a part of a split.
        for (number, name, kind) in [
            (7, "skill", StepKind::Skill),
            (8, "reformat", StepKind::Reformat),
            (9, "squash-2", StepKind::Issue),
        ] {
            let text = format!("e{}", number + 1);
            let files = [(name, text.as_str())];
            let head = repo.on(&tip, &format!("{number}a"), EPIC, &files);
            tip = other(repo, &tip, name);
            tip = repo.on(&tip, name, EPIC, &files);
            prs.push(merged(number, &head, &tip, ""));
            step(name, kind, &[number]);
        }

        // The target moved to the PR's own head.
        let before = tip.clone();
        tip = repo.on(&tip, "10", EPIC, &[("f", "e11")]);
        prs.push(Merged {
            base: Some(before),
            ..merged(10, &tip, &tip, "")
        });
        step("forward", StepKind::Issue, &[10]);
        tip = other(repo, &tip, "end");
        for pr in &mut prs {
            pr.tip.clone_from(&tip);
        }
        (steps, prs)
    }

    /// Acceptance 1 and 6: exactly the epic's lines, whether the landings are
    /// recorded all at once or the later ones first.
    #[test]
    fn each_way_in_gives_the_epics_lines_and_no_others() {
        let mut repo = Repo::default();
        let (steps, prs) = every_way(&mut repo);
        let record = |parts: &[usize]| {
            let mut landed = Landed::default();
            for at in parts {
                let owed = owed(&StateTable::new(steps[*at..].to_vec()), &landed);
                for on in ["main", "b4"] {
                    let new = prs.iter().filter(|pr| {
                        pr.branch == on && owed.iter().any(|(_, owed)| *owed == pr.pr)
                    });
                    let new: Vec<&Merged> = new.collect();
                    assert_eq!(landed.add(&repo, &new), Ok(Vec::new()));
                }
            }
            landed.landings.sort_by(|one, other| one.pr.cmp(&other.pr));
            landed
        };
        let landed = record(&[0]);
        assert_eq!(record(&[4, 0]), landed);
        assert_eq!(landed.landings.len(), prs.len());
        for landing in &landed.landings {
            assert_eq!(landing.sure, Sure::Attributed, "{}", landing.pr);
            let how = match landing.pr.as_str() {
                "a/app#2" => How::Merge,
                "a/app#3" => How::Rebase,
                "a/app#10" => How::FastForward,
                _ => How::Squash,
            };
            assert_eq!(landing.how, how, "{}", landing.pr);
        }
        let patch = |landing: &Landing| patch_of(&repo, landing, &prs[0].tip).expect("a patch");
        let mut lines: Vec<String> = landed
            .counted()
            .flat_map(patch)
            .flat_map(|file| file.lines)
            .collect();
        lines.sort();
        let mut expected: Vec<String> = (1..=11).map(|number| format!("+e{number}")).collect();
        expected.sort();
        assert_eq!(lines, expected);
        assert_eq!(landed.targets[0].start, id("other 1"));
    }

    /// A PR of two commits, for the files `a` and `b`, made anew on `main`.
    #[test]
    fn a_rebase_has_the_prs_commits_and_no_others() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("o", "0")]);
        let first = repo.on(&base, "first", ["owner at 1", "owner"], &[("a", "1")]);
        let head = repo.on(&first, "second", ["owner at 2", "owner"], &[("b", "2")]);
        let empty = repo.on(&head, "third", ["owner at 3", "owner"], &[]);
        let missing =
            |count: u32| Sure::Partly(format!("{count} of the PR's commits are not found"));
        // Who wrote and who made the commit of `a` on the target, the commits
        // after it, the PR's head, and what is told of it.
        let last: (&str, &[(&str, &str)]) = ("owner at 2", &[("b", "2")]);
        let amended: (&str, &[(&str, &str)]) = ("owner at 2", &[("b", "3")]);
        let nothing: (&str, &[(&str, &str)]) = ("owner at 3", &[]);
        let cases = [
            (
                ["owner at 1", "forge"],
                vec![last],
                &head,
                true,
                Sure::Attributed,
            ),
            (
                ["owner at 1", "forge"],
                vec![last, nothing],
                &empty,
                true,
                Sure::Attributed,
            ),
            (
                ["owner at 1", "forge"],
                vec![amended],
                &head,
                true,
                missing(1),
            ),
            // Another brought the same line, or the commit itself.
            (
                ["other at 1", "forge"],
                vec![last],
                &head,
                false,
                missing(1),
            ),
            (
                ["owner at 1", "other"],
                vec![last],
                &head,
                false,
                missing(1),
            ),
        ];
        for (number, (by, commits, head, whole, sure)) in cases.into_iter().enumerate() {
            let other = repo.on(&base, &format!("other {number}"), EPIC, &[("o", "1")]);
            let mut tip = repo.on(&other, &format!("a {number}"), by, &[("a", "1")]);
            let before = if whole { &other } else { &tip.clone() };
            for (at, (author, files)) in commits.into_iter().enumerate() {
                tip = repo.on(&tip, &format!("{number} {at}"), [author, "forge"], files);
            }
            let found = extent(&repo, &merged(1, head, &tip, &tip)).expect("its commits");
            assert_eq!(
                (found.how, &found.before),
                (How::Rebase, before),
                "{number}"
            );
            assert_eq!(found.sure, sure, "{number}");
        }
        // Each commit was changed on its way, so nothing tells this from a squash.
        let by = ["owner at 1", "forge"];
        let one = repo.on(&base, "first anew", by, &[("a", "3")]);
        let tip = repo.on(&one, "second anew", ["owner at 2", "forge"], &[("b", "3")]);
        let mut landed = Landed::default();
        let pr = merged(1, &head, &tip, &tip);
        landed.add(&repo, &[&pr]).expect("its landing");
        let [found] = &landed.landings[..] else {
            panic!("one landing");
        };
        assert_eq!(
            (found.how, found.before.as_ref()),
            (How::Squash, Some(&one))
        );
        assert!(!found.is_whole());
    }

    /// What is recorded later about earlier commits leaves nothing behind, and
    /// a landing whose commits are gone keeps what was known of them.
    #[test]
    fn the_order_of_the_records_makes_no_difference() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("a", "0")]);
        let one = repo.on(&base, "one", EPIC, &[("a", "1")]);
        let two = repo.on(&one, "two", EPIC, &[("a", "2")]);
        let edit = repo.on(&two, "edit", EPIC, &[("a", "3")]);
        let (first, second) = (merged(1, &one, &one, &edit), merged(2, &two, &two, &edit));
        let first = Merged {
            base: Some(base.clone()),
            ..first
        };
        let second = Merged {
            base: Some(one.clone()),
            ..second
        };
        let mut landed = Landed::default();
        for one in [&second, &first] {
            assert_eq!(landed.add(&repo, &[one]), Ok(Vec::new()));
        }
        let target = landed.target("a/app", "main").expect("a start");
        assert_eq!(
            (&target.start, target.by.as_str()),
            (&base, "landing a/app#1")
        );
        assert!(!landed.has_start("a/app"));
        let later: Vec<_> = landed
            .later
            .iter()
            .map(|it| (&it.commit, it.relation))
            .collect();
        assert_eq!(later, [(&edit, Relation::Edits)]);

        // Somebody pushed over the branch.
        let known = landed.landings.clone();
        let over = repo.on(&one, "over", EPIC, &[("a", "9")]);
        let gone = Merged {
            tip: over.clone(),
            ..second.clone()
        };
        let again = Merged {
            tip: over,
            text: "other".to_owned(),
            ..first
        };
        let said = landed.add(&repo, &[&gone, &again]).expect("read");
        assert_eq!(
            said,
            [
                "changed a/app#2: its certainty",
                "changed a/app#1: its text"
            ]
        );
        let row = landed.get("a/app#2").expect("2");
        assert_eq!(row.sure, Sure::Unknown(LEFT_TARGET.to_owned()));
        assert_eq!((row.range(), &row.last), (None, &Some(two)));
        assert_eq!(row.identity, known[0].identity);
        assert_eq!(landed.get("a/app#1"), Some(&known[1]));

        // So did the commit before it: the other is still told.
        repo.0.remove(&one);
        let mut alone = landed.clone();
        alone.landings.retain(|it| it.pr == "a/app#2");
        alone.landings[0].sure = Sure::Attributed;
        let new = repo.on(&base, "new", EPIC, &[("b", "1")]);
        let there = Merged {
            base: Some(base.clone()),
            ..merged(3, &new, &new, &new)
        };
        let gone = Merged { tip: new, ..gone };
        alone.add(&repo, &[&gone, &there]).expect("read");
        assert_eq!(alone.get("a/app#3").expect("3").sure, Sure::Attributed);
        assert!(matches!(alone.landings[0].sure, Sure::Unknown(_)));

        // An earlier run's record adds what is missing and changes nothing.
        let mut new = Landed::default();
        new.starts("a/app", "main", &edit, "s3");
        // But for how far that run looked: it recorded the landings.
        let mut kept = new.targets.clone();
        kept[0].seen.clone_from(&landed.targets[0].seen);
        new.adopt(landed.clone());
        assert_eq!((&new.targets, &new.landings), (&kept, &landed.landings));
    }

    /// A record of an earlier look can have the landing within a PR that lacks its commit,
    /// or that has it and never merged.
    #[test]
    fn what_a_pr_came_in_with_is_taken_back() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("o", "0")]);
        let own = repo.on(&base, "own", EPIC, &[("b", "2")]);
        let inner = repo.on(&base, "inner", ["owner", "forge"], &[("b", "2")]);
        let work = Merged {
            branch: "top".to_owned(),
            ..merged(2, &own, &inner, &inner)
        };
        for head in [&base, &inner] {
            let mut landed = Landed::default();
            let wrong = Merged {
                outer: Some(("a/app#1".to_owned(), head.clone())),
                ..work.clone()
            };
            landed.add(&repo, &[&wrong]).expect("recorded");
            assert_eq!(landed.counted().count(), 0);
            let lines = landed.add(&repo, &[&work]).expect("read again");
            assert!(lines[0].contains("outer PR"), "{lines:?}");
            let counted: Vec<&str> = landed.counted().map(|it| it.pr.as_str()).collect();
            assert_eq!(counted, ["a/app#2"]);
            assert_eq!(landed.add(&repo, &[&work]), Ok(Vec::new()));
        }
    }

    /// A PR into another's branch is recorded before that one is known.
    #[test]
    fn a_stack_counts_once_when_its_outer_pr_comes_late() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("o", "0")]);
        let outer = repo.on(&base, "outer", EPIC, &[("a", "1")]);
        let own = repo.on(&outer, "own", EPIC, &[("b", "2")]);
        let inner = repo.on(&outer, "inner", ["owner", "forge"], &[("b", "2")]);
        let commit = repo.on(&base, "stack", EPIC, &[("a", "1"), ("b", "2")]);
        let mut landed = Landed::default();
        let small = Merged {
            branch: "top".to_owned(),
            ..merged(2, &own, &inner, &inner)
        };
        landed.add(&repo, &[&small]).expect("inner");
        assert_eq!(landed.counted().count(), 1);
        let large = Merged {
            source: Some("top".to_owned()),
            ..merged(1, &inner, &commit, &commit)
        };
        landed.add(&repo, &[&large]).expect("outer");
        let counted: Vec<&str> = landed.counted().map(|it| it.pr.as_str()).collect();
        assert_eq!(counted, ["a/app#1"]);
        assert_eq!(
            landed.get("a/app#2").expect("2").within.as_deref(),
            Some("a/app#1")
        );
        assert_eq!(landed.targets.len(), 1);
        // A step that starts now has a look at the default branch on record.
        landed.starts("a/app", "main", &commit, "s3");
        let target = landed.target("a/app", "main").expect("a start");
        assert_eq!(
            (&target.start, target.by.as_str()),
            (&base, "landing a/app#1, step s3")
        );
        assert!(landed.has_start("a/app"));
    }

    /// A landing that nothing could be told of at first keeps what was known.
    #[test]
    fn an_unknown_landing_is_filled_and_not_replaced() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("a", "0")]);
        let one = repo.on(&base, "one", EPIC, &[("a", "1")]);
        let first = Merged {
            base: Some(base.clone()),
            reviewed: Some(one.clone()),
            text: "as it landed".to_owned(),
            ..merged(1, &one, &one, &base)
        };
        let mut landed = Landed::default();
        landed.add(&repo, &[&first]).expect("read");
        assert_eq!(landed.landings[0].range(), None);
        let kept = landed.landings[0].clone();
        let gone = Merged {
            head: String::new(),
            commit: None,
            reviewed: None,
            text: String::new(),
            ..first.clone()
        };
        assert_eq!(landed.unknown(&gone, LEFT_TARGET), None);
        assert_eq!(landed.landings, std::slice::from_ref(&kept));
        let now = Merged {
            tip: one.clone(),
            reviewed: None,
            text: "edited".to_owned(),
            ..first
        };
        let said = landed.add(&repo, &[&now]).expect("read");
        assert_eq!(said, ["changed a/app#1: its text, certainty"]);
        let row = &landed.landings[0];
        assert_eq!((&row.reviewed, &row.text), (&kept.reviewed, &kept.text));
        assert_eq!(
            (row.range(), &row.sure),
            (Some((base.as_str(), one.as_str())), &Sure::Attributed)
        );
    }

    /// The forge had no such PR at first, so not even its branch was known.
    #[test]
    fn a_landing_found_late_is_followed_on_its_branch() {
        let mut repo = Repo::default();
        let base = repo.on("", "base", EPIC, &[("a", "0")]);
        let one = repo.on(&base, "one", EPIC, &[("a", "1")]);
        let edit = repo.on(&one, "edit", EPIC, &[("a", "2")]);
        let gone = Merged {
            pr: "a/app#1".to_owned(),
            step: "s1".to_owned(),
            ..Merged::default()
        };
        let mut landed = Landed::default();
        landed.unknown(&gone, "the forge doesn't have the PR");
        let mut landed = Landed::parse(&landed.render()).expect("a record");
        let found = Merged {
            base: Some(base),
            ..merged(1, &one, &one, &edit)
        };
        landed.add(&repo, &[&found]).expect("read");
        assert_eq!(landed.landings[0].branch, "main");
        assert_eq!(landed.later[0].commit, edit);

        // A later session takes what came later over with the landing.
        let mut new = Landed::default();
        new.starts("a/app", "main", &id("base"), "s1");
        new.adopt(landed.clone());
        assert_eq!(
            (&new.later, &new.landings),
            (&landed.later, &landed.landings)
        );
        assert_eq!(new.targets[0].seen, edit);
    }

    #[test]
    fn a_skill_step_can_change_each_project_that_the_epic_names() {
        let issue = Step::new("one", StepKind::Issue, Some("a/app#2"));
        let mut skill = Step::new("two", StepKind::Skill, Some("a/lib#3"));
        skill.mr = vec!["a/web#4".to_owned()];
        let table = StateTable::new(vec![issue.clone(), skill.clone()]);
        let of = |epic, step| projects(epic, &table, step).into_iter().collect::<Vec<_>>();
        assert_eq!(of("a/epic#1", &issue), ["a/app"]);
        assert_eq!(
            of("a/epic#1", &skill),
            ["a/app", "a/epic", "a/lib", "a/web"]
        );
        assert_eq!(of("a&1", &skill), ["a/app", "a/lib", "a/web"]);
    }
}
