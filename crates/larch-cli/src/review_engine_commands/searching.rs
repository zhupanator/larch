//! A round's searches (#9553): every finder at the same time, each in its own
//! conversation, and the repository's rules that each of them reads.

use super::{
    covering::{Cover, Covered, cover},
    driving::{Out, Work, counting},
    keeping::{Keeper, restored},
    sorting::{Launcher, at_once},
};
use crate::implement_epic_commands::review_cli::ReviewClone;
use larch_adapters::GixRepository;
use larch_core::{
    GitPath, ObjectId, RepositoryError, RepositoryErrorKind, RepositoryRead as _,
    Revision as GitRevision, balanced_fence_line_indices,
    review_engine::{
        call::{CallId, Duty},
        conversation::{Launched, Missed, RunsOn},
        evidence::{AnswerFile, Findings},
        left::Gap,
        panel::{Panel, Reviewer},
        searching::{Material, Texts, read_answer},
        subject::{Assignment, Party, Place, Revision},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

/// What a round's finders are asked.
pub struct Asked<'a> {
    pub keeper: &'a Keeper<'a>,
    pub place: &'a Place,
    /// Each finder with what it is assigned.
    pub finders: &'a [(Party, Assignment)],
    pub material: &'a Material<'a>,
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    /// As in [`Cover::takes_part`].
    pub takes_part: &'a [Party],
    /// As in [`Work::holds`].
    pub holds: &'a (dyn Fn(&str) -> Result<bool, String> + Sync),
    /// The launches to count as lost, as in [`Work::lost`].
    pub lost: &'a [Launched],
}

/// How a round's searches ended. Only the first goes on to the judge. After the
/// others the same command asks again only those that didn't answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Searched {
    Done {
        /// In the order of [`Asked::finders`].
        answers: Vec<Findings>,
        /// The proposers that are out.
        gaps: Vec<Gap>,
        /// Whose work a stand-in did, and why.
        replaced: Vec<Missed>,
    },
    /// As [`Covered::NoReviewer`]: there is no review.
    NoReviewer(Vec<Missed>),
    SignedOut(Party),
    Stopped,
    NotLaunched(String),
    Uncertain(Vec<Launched>),
}

/// Have every finder of the round search, all at the same time.
///
/// # Errors
/// What [`cover`] and [`Keeper::answer`] refuse.
pub fn search(asked: &Asked<'_>, launch: &Launcher<'_>) -> Result<Searched, String> {
    let ends = at_once(asked.finders, |finder| one(asked, finder, launch));
    let (mut answers, mut gaps, mut replaced) = (Vec::new(), Vec::new(), Vec::new());
    let mut uncertain = Vec::new();
    let mut halted = None;
    for end in ends {
        let other = match end? {
            Covered::Answered { answer, instead_of } => {
                answers.push(answer);
                replaced.extend(instead_of);
                continue;
            }
            Covered::Gap(gap) => {
                gaps.push(gap);
                continue;
            }
            Covered::Uncertain(open) => {
                uncertain.push(*open);
                continue;
            }
            Covered::NoReviewer(missed) => Searched::NoReviewer(missed),
            Covered::SignedOut(party) => Searched::SignedOut(party),
            Covered::Stopped => Searched::Stopped,
            Covered::NotLaunched(why) => Searched::NotLaunched(why),
        };
        halted = halted.or(Some(other));
    }
    Ok(if !uncertain.is_empty() {
        Searched::Uncertain(uncertain)
    } else if let Some(halted) = halted {
        halted
    } else {
        Searched::Done {
            answers,
            gaps,
            replaced,
        }
    })
}

fn one(
    asked: &Asked<'_>,
    (finder, assignment): &(Party, Assignment),
    launch: &Launcher<'_>,
) -> Result<Covered<Findings>, String> {
    let call = CallId {
        place: asked.place.clone(),
        reviewer: finder.clone(),
        stands_for: None,
        assignment: assignment.clone(),
        duty: Duty::Search,
        part: 1,
        attempt: 1,
    };
    let dir = asked.keeper.conversation(finder, assignment);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let before = before(asked, &call)?;
    let revisions = asked.material.revisions;
    let bound = serde_json::to_string_pretty(revisions).map_err(|error| error.to_string())?;
    let texts = Texts::of(&call)?;
    let version = texts.version();
    let with = Cover {
        dir: &dir,
        panel: asked.panel,
        runs_on: asked.runs_on,
        takes_part: asked.takes_part,
    };
    cover(&call, &with, &mut |call, runs_on| {
        let setup = &asked.panel.reviewer(&call.reviewer)?.setup;
        let fits = |answer: &Findings| {
            if answer.revisions == revisions {
                Ok(())
            } else {
                Err(format!("{} searched other commits", answer.call))
            }
        };
        counting(asked.lost, |lost| {
            let work = Work {
                dir: &dir,
                call,
                runs_on,
                bound: &bound,
                files: &|chosen, refused| texts.files(asked.material, chosen, refused),
                read: &|reply| {
                    let of = (&reply.of.call, setup, version.as_str());
                    read_answer(of, revisions, before, &reply.answer)
                },
                lost,
                holds: asked.holds,
                restored: &|of| {
                    let answer = restored::<Findings>(&dir, &of.call)?;
                    answer.as_ref().map_or(Ok(()), fits)?;
                    Ok(answer)
                },
            };
            (asked.keeper).answer(&work, &fits, &mut |chosen, stage| {
                launch(call, chosen, stage)
            })
        })
    })
}

/// How many findings the role raised on its assignment in the rounds before,
/// itself or by its stand-in.
fn before(asked: &Asked<'_>, call: &CallId) -> Result<u32, String> {
    let mut count = 0;
    for round in 1..call.place.round {
        let mut own = AnswerFile::of(call);
        own.round = round;
        let mut files = vec![own.clone()];
        if let Some(substitute) = asked.panel.substitute(&call.reviewer) {
            files.push(AnswerFile {
                reviewer: Party::new(substitute.role.id)?,
                stands_for: Some(call.reviewer.clone()),
                ..own
            });
        }
        for file in files {
            let kept: Option<Findings> = asked.keeper.kept(&file)?;
            count += kept.map_or(0, |it| it.findings.len());
        }
    }
    u32::try_from(count).map_err(|error| error.to_string())
}

/// The names of the files that hold a repository's rules, at its top and in the
/// directories of what changed.
const RULE_FILES: [&str; 5] = [
    "AGENTS.md",
    "CLAUDE.md",
    "CONTRIBUTING.md",
    "ARCHITECTURAL_INVARIANTS.md",
    "ARCHITECTURAL_GUIDELINES.md",
];

/// The rule files that bind a change of the files `changed`, whole, as they
/// stand at the base of `revision`: those of the top, those of each directory
/// above a changed file, and those that one of them imports by a line
/// `@<path>`. One that is a symlink stands under the name of the file it leads
/// to, and one that leads to none there says so in place of its text. An import
/// that is no file of the repository is left out. A repository without any rule
/// file gives none.
///
/// # Errors
/// A commit or a file that can't be read, and a rule file that is no UTF-8.
pub fn rule_files(
    clone: &ReviewClone<'_>,
    revision: &Revision,
    changed: &BTreeSet<String>,
) -> Result<Vec<(String, String)>, String> {
    let base = revision.base.as_str();
    let failed =
        |error: &dyn std::fmt::Display| format!("cannot read the rules at {base}: {error}");
    let repository = clone.repository()?;
    let commit = repository
        .resolve_revision(&GitRevision::new(base))
        .map_err(|error| failed(&error))?;
    let mut directories = BTreeSet::from([""]);
    for path in changed {
        let ends = path.match_indices('/').map(|(at, _)| &path[..=at]);
        directories.extend(ends);
    }
    let mut due: Vec<String> = (directories.iter())
        .flat_map(|directory| RULE_FILES.map(|name| format!("{directory}{name}")))
        .rev()
        .collect();
    let mut seen = BTreeSet::new();
    let mut found = BTreeMap::new();
    while let Some(named) = due.pop() {
        if !seen.insert(named.clone()) {
            continue;
        }
        let path = leads(&repository, &commit, &named).map_err(|error| failed(&error))?;
        let text = match &path {
            None => None,
            Some(path) => {
                match repository.blob_at_commit(&commit, &GitPath::new(path.as_bytes())) {
                    // A directory or a submodule is no rule file.
                    Err(error) if error.kind() == RepositoryErrorKind::ObjectType => None,
                    text => text.map_err(|error| failed(&error))?,
                }
            }
        };
        let (Some(path), Some(text)) = (&path, text) else {
            if path.as_ref() != Some(&named) {
                let gone = "This name leads by a symlink to no file of the repository.\n";
                found.insert(named, gone.to_owned());
            }
            continue;
        };
        if *path != named {
            due.push(path.clone());
            continue;
        }
        let text = String::from_utf8(text).map_err(|_| failed(&format!("{path} is no UTF-8")))?;
        let directory = path.rfind('/').map_or("", |at| &path[..=at]);
        due.extend(imports(&text).filter_map(|import| within(directory, import)));
        found.insert(named, text);
    }
    Ok(found.into_iter().collect())
}

/// The most symlinks followed for one path, as an operating system has such a
/// limit too.
const LINKS: usize = 40;

/// The path that `path` leads to at `commit`, each symlink in it followed. `None`
/// for one that leads out of the repository or round in a circle.
fn leads(
    repository: &GixRepository,
    commit: &ObjectId,
    path: &str,
) -> Result<Option<String>, RepositoryError> {
    let mut path = path.to_owned();
    for _ in 0..LINKS {
        let mut link = None;
        for end in (path.match_indices('/').map(|(at, _)| at)).chain([path.len()]) {
            let name = GitPath::new(&path.as_bytes()[..end]);
            if repository.is_symlink_at_commit(commit, &name)? {
                let to = repository.blob_at_commit(commit, &name)?;
                link = Some((end, to.unwrap_or_default()));
                break;
            }
        }
        let Some((end, to)) = link else {
            return Ok(Some(path));
        };
        let directory = path[..end].rfind('/').map_or("", |at| &path[..=at]);
        let to = String::from_utf8(to).ok();
        let Some(to) = to.and_then(|to| within(directory, &format!("{to}{}", &path[end..]))) else {
            return Ok(None);
        };
        path = to;
    }
    Ok(None)
}

/// The paths that `text` imports, one a line. An example in a fence is none.
fn imports(text: &str) -> impl Iterator<Item = &str> {
    let lines: Vec<&str> = text.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    (lines.into_iter().enumerate())
        .filter(move |(at, _)| !fenced.contains(at))
        .filter_map(|(_, line)| line.trim().strip_prefix('@'))
        .filter(|path| !path.is_empty() && !path.contains(char::is_whitespace))
}

/// The path in the repository that `import` names in `directory`, `None` for
/// one outside it.
fn within(directory: &str, import: &str) -> Option<String> {
    if import.starts_with(['/', '~']) {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in directory.split('/').chain(import.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
