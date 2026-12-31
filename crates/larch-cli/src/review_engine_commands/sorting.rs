//! The judge's calls on a round's new claims (#9553): every part at the same
//! time, then the one for duplicates across parts, and one saved result.
//!
//! The claims and their parts are on disk before the first call, and the sorted
//! claims before anyone is told of them. So the same command again goes on where
//! a stopped one ended, and no decision on record is asked for again.

use super::driving::{Brought, Ended, Out, Work, attempted, drive, keep, load, miss, save};
use crate::run_and_debug_commands::review::held_in_turn;
use larch_adapters::GixRepository;
use larch_core::{
    GitPath, ObjectId, RepositoryRead as _, Revision as GitRevision,
    implement_epic::panel_answer::Fault,
    redact_issue_text_outbound,
    review_engine::{
        call::{CallId, Duty},
        claims::{Inventory, Outcome, Sorting},
        conversation::{Launch, Launched, RunsOn},
        panel::{Level, Panel, Reviewer, Right},
        record::{Record, RecordRef, write},
        sorting::{
            Ground, Judged, Material, Plan, call, join_files, part_files, plan, read_join,
            read_part,
        },
        subject::{Assignment, Digest, Party, Revision, Unit},
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The undecided claims.
const CLAIMS: &str = "claims.json";
const PLAN: &str = "sorting.json";
/// The sorted claims.
const SORTED: &str = "sorted.json";

/// Whether a file whose path ends in a name is there, by the most lines it has.
pub type Lines<'a> = dyn Fn(&str) -> Result<usize, String> + Sync + 'a;

/// What is to be sorted, by whom and where.
pub struct Asked<'a> {
    /// The directory of the round's claims.
    pub dir: &'a Path,
    /// The directory of the judge's conversation on an assignment.
    pub conversation: &'a (dyn Fn(&Assignment) -> PathBuf + Sync),
    /// The round's new claims, undecided.
    pub inventory: &'a Inventory,
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    pub material: &'a Material<'a>,
    pub lines: &'a Lines<'a>,
    /// Most tokens of claims for one judge: [`PART_TOKENS`](larch_core::review_engine::sorting::PART_TOKENS).
    pub limit: usize,
    /// The launches to count as failed attempts, whose end nobody knows. Each is
    /// one that [`Sorted::Uncertain`] named.
    pub lost: &'a [Launched],
}

/// How the sorting ended. Only the first is a result, and the others spend no
/// attempt: the same command again goes on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Sorted {
    /// Every claim is decided, or went on undecided. It is on disk.
    Done(Box<Inventory>),
    Stopped,
    /// This reviewer has no login.
    SignedOut(Party),
    NotLaunched(String),
    /// These launches may have run and been paid for, and left no reply.
    Uncertain(Vec<Launched>),
}

/// Runs one call, by whom it is, in the directory of its files. Several run at
/// the same time.
pub type Launcher<'a> = dyn Fn(&CallId, &Launch, &Path) -> Result<Brought, String> + Sync + 'a;

/// Have the round's new claims sorted to the end. Without a claim it calls
/// nobody.
///
/// # Errors
/// Claims, a plan or a result on disk that are not of this round's claims and
/// material, and what [`drive`] refuses.
pub fn sort(asked: &Asked<'_>, launch: &Launcher<'_>) -> Result<Sorted, String> {
    let inventory = asked.inventory;
    if inventory.claims.is_empty() {
        inventory.check()?;
        return Ok(Sorted::Done(Box::new(inventory.clone())));
    }
    if inventory.sorting != Sorting::Pending {
        return Err(format!("the claims of {} were sorted", inventory.place));
    }
    let judge = judge(asked)?;
    let plan = freeze(asked, judge)?;
    if let Some(before) = sorted(asked)? {
        return Ok(Sorted::Done(Box::new(before)));
    }
    let party = Party::new(judge.role.id)?;
    let ground = Ground {
        lines: asked.lines,
        spec: asked.material.spec_texts(),
    };
    let numbered = || (1..).zip(&plan.parts);
    let calls: Vec<CallId> = numbered()
        .map(|(number, _)| call(&inventory.place, &party, Duty::Sort, number))
        .collect::<Result<_, _>>()?;
    let ends: Vec<Result<End<_>, String>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (calls.iter().zip(&plan.parts))
            .map(|(call, part)| {
                let (plan, ground) = (&plan, &ground);
                scope.spawn(move || {
                    let bound = bound(plan, part)?;
                    let files = |refused: Option<&str>| {
                        part_files(inventory, part, asked.material, refused)
                    };
                    let read = |answer: &str| read_part(part, ground, answer);
                    ask(asked, (judge, call), (&bound, &files, &read), launch)
                })
            })
            .collect();
        (threads.into_iter())
            .map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|_| Err("a judge's call panicked".to_owned()))
            })
            .collect()
    });
    let parts = match together(ends)? {
        Ok(parts) => parts,
        Err(halted) => return Ok(halted),
    };
    let judged = Judged::new(&plan, &parts)?;
    let mut all = Vec::new();
    for call in &calls {
        all.extend(attempted(&(asked.conversation)(&call.assignment), call)?);
    }
    let open = judged.open();
    let twins = if open.is_empty() {
        Some(Vec::new())
    } else {
        let last = call(&inventory.place, &party, Duty::Join, 1)?;
        let bound = bound(&plan, &open)?;
        let files = |refused: Option<&str>| join_files(inventory, &open, asked.material, refused);
        let read = |answer: &str| read_join(&plan, &open, answer);
        let end = ask(asked, (judge, &last), (&bound, &files, &read), launch)?;
        all.extend(attempted(&(asked.conversation)(&last.assignment), &last)?);
        match end {
            End::Answered(twins) => Some(twins),
            End::Failed => None,
            End::Halted(halted) => return Ok(halted),
        }
    };
    let done = Inventory {
        sorting: public(judged.sorted(all, twins.as_deref()))?,
        ..inventory.clone()
    };
    commit(asked, done).map(|done| Sorted::Done(Box::new(done)))
}

/// The panel's judge at the level of the claims.
fn judge<'a>(asked: &Asked<'a>) -> Result<&'a Reviewer, String> {
    let level = match asked.inventory.place.unit {
        Unit::Child { .. } => Level::Child,
        _ => Level::Epic,
    };
    (asked.panel.reviewers().iter())
        .find(|one| {
            let role = &one.role;
            role.level == level && role.may(Right::Sort) && role.covers.is_none()
        })
        .ok_or_else(|| "the panel has no judge".to_owned())
}

/// What a call is bound to: the frozen sorting, and what of it the call is
/// about.
fn bound(plan: &Plan, about: &impl serde::Serialize) -> Result<String, String> {
    let about = serde_json::to_string(about).map_err(|error| error.to_string())?;
    Ok(format!("{}\n{about}\n", Digest::of(&write(plan)?)))
}

/// Keep the claims and how they are to be decided, or go on with what was kept.
/// The parts stay what they were at the start.
fn freeze(asked: &Asked<'_>, judge: &Reviewer) -> Result<Plan, String> {
    let (dir, inventory) = (asked.dir, asked.inventory);
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let _held = held_in_turn(dir)?;
    let claims = write(inventory)?;
    match load::<Inventory>(dir, CLAIMS, &inventory.place)? {
        None => keep(dir, CLAIMS, claims.as_bytes())?,
        Some(before) if before == *inventory => {}
        Some(_) => {
            return Err(format!(
                "{} holds other claims than the round's answers do",
                dir.join(CLAIMS).display()
            ));
        }
    }
    let party = Party::new(judge.role.id)?;
    let substitute = (asked.panel.substitute(&party))
        .ok_or_else(|| format!("{party} has no substitute in the panel"))?;
    let mut now = plan(
        (inventory, RecordRef::of(inventory, &claims)),
        asked.material,
        (&judge.setup, &substitute.setup),
        asked.limit,
    );
    if let Some(before) = load::<Plan>(dir, PLAN, &inventory.place)? {
        now.parts.clone_from(&before.parts);
        if before != now {
            return Err(format!(
                "{}: the sorting was begun with another judge, brief or material",
                dir.join(PLAN).display()
            ));
        }
        return Ok(before);
    }
    save(dir, PLAN, &now)?;
    Ok(now)
}

/// The result on disk, if there is one, held to the round's claims.
fn sorted(asked: &Asked<'_>) -> Result<Option<Inventory>, String> {
    let Some(before) = load::<Inventory>(asked.dir, SORTED, &asked.inventory.place)? else {
        return Ok(None);
    };
    let undecided = Inventory {
        sorting: Sorting::Pending,
        ..before.clone()
    };
    if undecided == *asked.inventory && before.sorting != Sorting::Pending {
        Ok(Some(before))
    } else {
        Err(format!(
            "{} holds other claims than the round's answers do",
            asked.dir.join(SORTED).display()
        ))
    }
}

/// Save the result. The first one stands.
fn commit(asked: &Asked<'_>, done: Inventory) -> Result<Inventory, String> {
    let _held = held_in_turn(asked.dir)?;
    if let Some(before) = sorted(asked)? {
        return Ok(before);
    }
    save(asked.dir, SORTED, &done)?;
    Ok(done)
}

/// The judges' own words in their public form, since the record is posted.
fn public(mut sorting: Sorting) -> Result<Sorting, String> {
    let clean = |text: &mut String| -> Result<(), String> {
        *text = redact_issue_text_outbound(text).map_err(|error| error.to_string())?;
        Ok(())
    };
    if let Sorting::Ended { groups, same, .. } = &mut sorting {
        let outcomes = groups.iter_mut().map(|group| &mut group.outcome);
        let mut words = Vec::new();
        for one in same {
            words.push(&mut one.why);
            if let Some(Outcome::Decided { fact, .. }) = &mut one.was {
                words.push(fact);
            }
        }
        words.extend(outcomes.filter_map(|outcome| match outcome {
            Outcome::Decided { fact, .. } => Some(fact),
            Outcome::Unfiltered => None,
        }));
        words.into_iter().try_for_each(clean)?;
    }
    Ok(sorting)
}

/// How the judge's work on one brief ended.
enum End<T> {
    Answered(T),
    /// Every attempt failed, the substitute's too.
    Failed,
    Halted(Sorted),
}

/// Every part's lines, `None` for one that failed, or what holds the sorting.
#[expect(
    clippy::type_complexity,
    reason = "the inner result is the way out of the caller"
)]
fn together<T>(
    ends: Vec<Result<End<T>, String>>,
) -> Result<Result<Vec<Option<T>>, Sorted>, String> {
    let mut parts = Vec::new();
    let mut uncertain = Vec::new();
    let mut halted = None;
    for end in ends {
        match end? {
            End::Answered(lines) => parts.push(Some(lines)),
            End::Failed => parts.push(None),
            End::Halted(Sorted::Uncertain(open)) => uncertain.extend(open),
            End::Halted(other) => halted = halted.or(Some(other)),
        }
    }
    Ok(if !uncertain.is_empty() {
        Err(Sorted::Uncertain(uncertain))
    } else if let Some(halted) = halted {
        Err(halted)
    } else {
        Ok(parts)
    })
}

/// What a judge is asked: what binds it, the files by why its last answer was
/// refused, and how its answer is read.
type Question<'a, T> = (
    &'a str,
    &'a dyn Fn(Option<&str>) -> Vec<(String, String)>,
    &'a dyn Fn(&str) -> Result<T, Fault>,
);

/// Have one brief answered by the judge in two attempts, else by its substitute
/// in one.
fn ask<T>(
    asked: &Asked<'_>,
    (judge, first): (&Reviewer, &CallId),
    (bound, files, read): Question<'_, T>,
    launch: &Launcher<'_>,
) -> Result<End<T>, String> {
    let dir = (asked.conversation)(&first.assignment);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let substitute = asked.panel.substitute(&first.reviewer);
    let mut turns = vec![(judge, first.clone())];
    if let Some(substitute) = substitute {
        turns.push((
            substitute,
            CallId {
                reviewer: Party::new(substitute.role.id)?,
                stands_for: Some(first.reviewer.clone()),
                ..first.clone()
            },
        ));
    }
    for (reviewer, call) in turns {
        asked.panel.asked(&call)?;
        let runs_on = (asked.runs_on)(reviewer);
        let lost = asked
            .lost
            .iter()
            .find(|it| it.call.assignment == call.assignment && it.call.reviewer == call.reviewer);
        let work = Work {
            dir: &dir,
            call: &call,
            runs_on: runs_on.as_ref(),
            bound,
            files: &|_, refused| files(refused),
            read: &|reply| read(&reply.answer),
            lost,
        };
        let ended = drive(&work, &mut |chosen, stage| launch(&call, chosen, stage))?;
        match ended {
            Ended::Answered(answer) => return Ok(End::Answered(answer)),
            // Each failed call is on record.
            Ended::Failed(_) => {}
            Ended::Out(Out::Unavailable(why)) => miss(&dir, &call, &why)?,
            Ended::SignedOut | Ended::Out(Out::SignedOut) => {
                return Ok(End::Halted(Sorted::SignedOut(call.reviewer)));
            }
            Ended::Stopped => return Ok(End::Halted(Sorted::Stopped)),
            Ended::NotLaunched(why) => return Ok(End::Halted(Sorted::NotLaunched(why))),
            Ended::Uncertain(open) => return Ok(End::Halted(Sorted::Uncertain(vec![*open]))),
        }
    }
    Ok(End::Failed)
}

/// The files of the reviewed and base revisions, by which a `false` is looked
/// up.
pub struct Trees {
    trees: Vec<Tree>,
}

struct Tree {
    repository: GixRepository,
    commit: ObjectId,
    paths: Vec<GitPath>,
}

/// More files than any repository that larch reviews has.
const MOST_FILES: usize = 1_000_000;

impl Trees {
    /// Those of each revision, in the clone that has it.
    ///
    /// # Errors
    /// A commit that can't be read.
    pub fn new(revisions: &[(&Path, &Revision)]) -> Result<Self, String> {
        let mut trees = Vec::new();
        for (clone, revision) in revisions {
            for commit in [&revision.head, &revision.base] {
                let failed = |error: &dyn std::fmt::Display| {
                    format!("cannot read the files of {commit}: {error}")
                };
                let repository = GixRepository::open(clone).map_err(|error| failed(&error))?;
                let commit = repository
                    .resolve_revision(&GitRevision::new(commit.as_str()))
                    .map_err(|error| failed(&error))?;
                let paths = repository
                    .files_at_commit(&commit, MOST_FILES)
                    .map_err(|error| failed(&error))?;
                trees.push(Tree {
                    repository,
                    commit,
                    paths,
                });
            }
        }
        Ok(Self { trees })
    }

    /// The most lines of a file whose path is `name` or ends in it, 0 where there
    /// is none. A judge may write the whole path on its machine too.
    ///
    /// # Errors
    /// A file that is there and can't be read.
    pub fn lines(&self, name: &str) -> Result<usize, String> {
        let below = |whole: &[u8], end: &[u8]| {
            whole
                .strip_suffix(end)
                .is_some_and(|it| it.is_empty() || it.ends_with(b"/"))
        };
        let mut most = 0;
        for tree in &self.trees {
            for path in &tree.paths {
                let own = path.as_bytes();
                let named = below(own, name.as_bytes())
                    || (name.starts_with('/') && below(name.as_bytes(), own));
                if !named {
                    continue;
                }
                let text = tree
                    .repository
                    .blob_at_commit(&tree.commit, path)
                    .map_err(|error| format!("cannot read {name}: {error}"))?
                    .unwrap_or_default();
                let ends = text.iter().filter(|byte| **byte == b'\n').count();
                let open = !text.is_empty() && !text.ends_with(b"\n");
                most = most.max(ends + usize::from(open));
            }
        }
        Ok(most)
    }
}
