//! The judge's calls on a round's new claims (#9553): every part at the same
//! time, then the one for duplicates across parts, and one saved result.
//!
//! The claims and their parts are on disk before the first call, and the sorted
//! claims before anyone is told of them. So the same command again goes on where
//! a stopped one ended, and no decision on record is asked for again.

use super::driving::{
    Brought, CONVERSATION, Ended, Ledger, Out, Work, answered, attempted, counting, drive, keep,
    load, miss, missed, save,
};
use crate::{implement_epic_commands::programs::handed_on, run_and_debug_commands::review::held};
use larch_adapters::GixRepository;
use larch_core::{
    GitPath, HeldFile, ObjectId, RepositoryRead as _, Revision as GitRevision,
    implement_epic::panel_answer::Fault,
    redact_issue_text_outbound,
    review_engine::{
        call::{CallId, Duty},
        claims::{Claim, Inventory, Outcome, Sorting},
        conversation::{ATTEMPTS, Launch, Launched, Ran, RunsOn, Silence},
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
pub(super) const CLAIMS: &str = "claims.json";
pub(super) const PLAN: &str = "sorting.json";
/// What the judge was given, as the plan has it: the scope, and each file by its digest.
pub const MATERIAL: &str = "sorting-material.txt";
/// The sorted claims.
pub const SORTED: &str = "sorted.json";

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
    /// As in [`Work::holds`].
    pub holds: &'a (dyn Fn(&str) -> Result<bool, String> + Sync),
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    pub material: &'a Material<'a>,
    pub lines: &'a Lines<'a>,
    /// Most tokens of claims for one judge: [`PART_TOKENS`](larch_core::review_engine::sorting::PART_TOKENS).
    pub limit: usize,
    /// The launches to count as failed attempts, whose end nobody knows. Each is
    /// one that [`Sorted::Uncertain`] named.
    pub lost: &'a [Launched],
    /// Asked before each batch of judges' calls, at the moment it is due.
    pub begin: Option<&'a Begin<'a>>,
    /// What came back from the review's comments, on a machine that has none of
    /// the judges' answers.
    pub restored: Option<Restored<'a>>,
}

/// A round's sorting as its comments hold it.
#[derive(Clone, Copy)]
pub struct Restored<'a> {
    /// What [`begin`] gave.
    pub plan: &'a Plan,
    /// The result, if there was one.
    pub sorted: Option<&'a Inventory>,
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
    /// The caller lets no call begin, and why.
    Refused(String),
    /// These launches may have run and been paid for, and left no reply.
    Uncertain(Vec<Launched>),
}

/// Let the calls of a batch begin, all that start together: the caller prices what
/// has ended, and records them before the first launch. It gives why none may
/// start. A call is named by who is to answer and by its part, at its first
/// attempt. A stand-in that takes over is a batch of its own, and several may ask
/// at the same time.
pub type Begin<'a> = dyn Fn(&[CallId]) -> Result<Option<String>, String> + Sync + 'a;

/// [`Begin`] for those of `calls` that have no answer yet in their conversation.
fn begun(
    asked: &Asked<'_>,
    begin: Option<&Begin<'_>>,
    calls: &[CallId],
) -> Result<Option<String>, String> {
    let Some(begin) = begin else {
        return Ok(None);
    };
    let mut left = Vec::new();
    for call in calls {
        if !answered(&(asked.conversation)(&call.assignment), call)? {
            left.push(call.clone());
        }
    }
    if left.is_empty() {
        Ok(None)
    } else {
        begin(&left)
    }
}

/// Runs one call, by whom it is, in the directory of its files. Several run at
/// the same time.
pub type Launcher<'a> = dyn Fn(&CallId, &Launch, &Path) -> Result<Brought, String> + Sync + 'a;

/// Freeze how the round's new claims are to be decided, for the caller to post
/// before it has them sorted: only with that does another machine know which
/// claims a judge's call was about. `None` without a claim.
///
/// # Errors
/// As [`sort`].
pub fn begin(asked: &Asked<'_>) -> Result<Option<Plan>, String> {
    let _held = taken(asked)?;
    Ok(frozen(asked)?.map(|(_, plan)| plan))
}

/// Have the round's new claims sorted to the end. Without a claim it calls
/// nobody. One command at a time sorts a round.
///
/// # Errors
/// Claims, a plan or a result on disk that are not of this round's claims and
/// material, and what [`drive`] refuses.
pub fn sort(asked: &Asked<'_>, launch: &Launcher<'_>) -> Result<Sorted, String> {
    let inventory = asked.inventory;
    let _held = taken(asked)?;
    let Some((judge, plan)) = frozen(asked)? else {
        return Ok(Sorted::Done(Box::new(inventory.clone())));
    };
    if let Some(sorted) = asked.restored.and_then(|it| it.sorted) {
        return brought(asked, sorted);
    }
    // A result that is there is held to the answers it was made of.
    let before = load::<Inventory>(asked.dir, SORTED, &inventory.place)?;
    let launch = before.is_none().then_some(launch);
    let own = Party::new(judge.role.id)?;
    let ground = Ground {
        lines: asked.lines,
        spec: asked.material.spec_texts(),
        architecture: asked.material.architecture(),
    };
    let numbered = || (1..).zip(&plan.parts);
    let calls: Vec<CallId> = numbered()
        .map(|(number, _)| call(&inventory.place, &own, Duty::Sort, number))
        .collect::<Result<_, _>>()?;
    // What is only read again calls nobody.
    let begin = asked.begin.filter(|_| launch.is_some());
    if let Some(why) = begun(asked, begin, &calls)? {
        return Ok(Sorted::Refused(why));
    }
    let work: Vec<(&CallId, &Vec<_>)> = calls.iter().zip(&plan.parts).collect();
    let ends = at_once(&work, |(call, part)| {
        let bound = bound(&plan, part)?;
        let files = |refused: Option<&str>| part_files(inventory, part, asked.material, refused);
        let read = |answer: &str, is_last| read_part(part, &ground, answer, is_last);
        ask(asked, (judge, call), (&bound, &files, &read), launch)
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
        let last = call(&inventory.place, &own, Duty::Join, 1)?;
        let only = std::slice::from_ref(&last);
        if let Some(why) = begun(asked, begin, only)? {
            return Ok(Sorted::Refused(why));
        }
        let bound = bound(&plan, &open)?;
        let files =
            |refused: Option<&str>| join_files(inventory, (&plan, &open), asked.material, refused);
        let read = |answer: &str, _| read_join(&plan, &open, answer);
        let end = ask(asked, (judge, &last), (&bound, &files, &read), launch)?;
        all.extend(attempted(&(asked.conversation)(&last.assignment), &last)?);
        match end {
            End::Answered(twins) => Some(twins),
            End::Failed => None,
            End::Halted(halted) => return Ok(halted),
        }
    };
    let done = Inventory {
        sorting: public(judged.sorted(all, twins.as_deref()))?.with_carried(&inventory.claims),
        ..inventory.clone()
    };
    match before {
        Some(before) if before == done => {}
        Some(_) => return Err(altered(asked)),
        None => save(asked.dir, SORTED, &done)?,
    }
    Ok(Sorted::Done(Box::new(done)))
}

/// Make the calls for `all` at the same time. One that panics fails alone.
pub fn at_once<I: Sync, T: Send>(
    all: &[I],
    call: impl Fn(&I) -> Result<T, String> + Sync,
) -> Vec<Result<T, String>> {
    let call = &call;
    std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for one in all {
            threads.push(scope.spawn(handed_on(move || call(one))));
        }
        let ended = threads.into_iter().map(|thread| {
            let ended = thread.join();
            ended.unwrap_or_else(|_| Err("a reviewer's call panicked".to_owned()))
        });
        ended.collect()
    })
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

/// The round's directory, for this command alone.
fn taken(asked: &Asked<'_>) -> Result<HeldFile, String> {
    let dir = asked.dir;
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    held(dir)
}

/// The judge and the plan of the round's claims, both kept. `None` without a
/// claim.
fn frozen<'a>(asked: &Asked<'a>) -> Result<Option<(&'a Reviewer, Plan)>, String> {
    let inventory = asked.inventory;
    let place = &inventory.place;
    let is_due = inventory.claims.iter().any(Claim::is_new);
    if is_due && inventory.sorting != Sorting::Pending {
        return Err(format!("the claims of {place} were sorted"));
    }
    // Before anything of it is kept here.
    if let Some(restored) = &asked.restored {
        let of_these = |sorted: &Inventory| {
            let undecided = Inventory {
                sorting: Sorting::Pending,
                ..sorted.clone()
            };
            undecided == *inventory && sorted.sorting != Sorting::Pending
        };
        if restored.plan.claims != RecordRef::of(inventory, &write(inventory)?)
            || !restored.sorted.is_none_or(of_these)
        {
            return Err(format!(
                "the sorting that came back is of other claims than those of {place}"
            ));
        }
        restored.sorted.map_or(Ok(()), Record::check)?;
    }
    hold_claims(asked)?;
    if !is_due {
        return Ok(None);
    }
    let judge = judge(asked)?;
    Ok(Some((judge, freeze(asked, judge)?)))
}

/// The sorted claims that came back, held to a result that is here.
fn brought(asked: &Asked<'_>, restored: &Inventory) -> Result<Sorted, String> {
    match load::<Inventory>(asked.dir, SORTED, &restored.place)? {
        Some(here) if here != *restored => Err(altered(asked)),
        _ => Ok(Sorted::Done(Box::new(restored.clone()))),
    }
}

fn altered(asked: &Asked<'_>) -> String {
    let path = asked.dir.join(SORTED);
    format!("{} isn't what the judges' answers give", path.display())
}

/// Keep the round's claims, none included, or hold them to the kept ones.
fn hold_claims(asked: &Asked<'_>) -> Result<(), String> {
    let (dir, inventory) = (asked.dir, asked.inventory);
    let claims = write(inventory)?;
    match load::<Inventory>(dir, CLAIMS, &inventory.place)? {
        None if [PLAN, SORTED].iter().any(|name| dir.join(name).exists()) => Err(format!(
            "{} is gone, though the sorting was begun",
            dir.join(CLAIMS).display()
        )),
        None => keep(dir, CLAIMS, claims.as_bytes()),
        Some(before) if before == *inventory => Ok(()),
        Some(_) => Err(format!(
            "{} holds other claims than the round's answers do",
            dir.join(CLAIMS).display()
        )),
    }
}

/// Keep how the claims are to be decided, or go on with what was kept here or
/// came back. The parts stay what they were at the start.
fn freeze(asked: &Asked<'_>, judge: &Reviewer) -> Result<Plan, String> {
    let (dir, inventory) = (asked.dir, asked.inventory);
    let claims = write(inventory)?;
    let party = Party::new(judge.role.id)?;
    let substitute = (asked.panel.substitute(&party))
        .ok_or_else(|| format!("{party} has no substitute in the panel"))?;
    let mut now = plan(
        (inventory, RecordRef::of(inventory, &claims)),
        asked.material,
        (&judge.setup, &substitute.setup),
        asked.limit,
    );
    let here = load::<Plan>(dir, PLAN, &inventory.place)?;
    let there = asked.restored.map(|it| it.plan);
    // Its parts may have been cut otherwise, but never more than one a claim.
    let sorts = (1..).zip(&inventory.claims);
    let mut calls: Vec<_> = sorts.map(|(number, _)| (Duty::Sort, number)).collect();
    calls.push((Duty::Join, 1));
    let mut begun = None;
    for (duty, number) in calls {
        let of = call(&inventory.place, &party, duty, number)?.assignment;
        if (asked.conversation)(&of).join(CONVERSATION).exists() {
            begun = Some(of);
            break;
        }
    }
    if let Some(before) = here.as_ref().or(there) {
        now.parts.clone_from(&before.parts);
        let same = *before == now && there.is_none_or(|there| *there == now);
        if !same && there.is_none() && begun.is_none() && before.claims == now.claims {
            // Nobody was asked by it here, so another larch or text takes its place.
            keep_plan(asked, &now)?;
            return Ok(now);
        }
        if !same {
            return Err(format!(
                "{}: the sorting was begun with another judge, brief or material",
                dir.join(PLAN).display()
            ));
        }
        if here.is_some() {
            return Ok(now);
        }
    } else if let Some(of) = begun {
        return Err(format!(
            "a judge was asked about {of}, and nothing here says about which claims"
        ));
    }
    keep_plan(asked, &now)?;
    Ok(now)
}

/// Keep the plan `now`, and beside it the text whose digest it has of the material: where
/// a repository moves, its present name goes into both.
fn keep_plan(asked: &Asked<'_>, now: &Plan) -> Result<(), String> {
    keep(asked.dir, MATERIAL, asked.material.text().as_bytes())?;
    save(asked.dir, PLAN, now)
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
/// refused, and how its answer is read, the last one of all with `true`.
type Question<'a, T> = (
    &'a str,
    &'a dyn Fn(Option<&str>) -> Vec<(String, String)>,
    &'a dyn Fn(&str, bool) -> Result<T, Fault>,
);

/// Have one brief answered by the judge in two attempts, else by its substitute
/// in one. Without a `launch` it only reads what is on record.
fn ask<T>(
    asked: &Asked<'_>,
    (judge, first): (&Reviewer, &CallId),
    (bound, files, read): Question<'_, T>,
    launch: Option<&Launcher<'_>>,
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
        // One that was out at this work stays replaced, though it is back.
        if missed(&dir, &call)?.is_some() {
            continue;
        }
        let runs_on = match launch {
            Some(_) => (asked.runs_on)(reviewer),
            None => Err(Out::Unavailable("nobody is called again".to_owned())),
        };
        if call.stands_for.is_some()
            && runs_on.is_ok()
            && let Some(why) = begun(asked, asked.begin, std::slice::from_ref(&call))?
        {
            return Ok(End::Halted(Sorted::Refused(why)));
        }
        let ended = counting(asked.lost, |lost| {
            let work = Work {
                dir: &dir,
                call: &call,
                runs_on: runs_on.as_ref(),
                bound,
                files: &|_, refused| files(refused),
                read: &|reply| match reply.ran {
                    Ran::Answered => {
                        read(&reply.answer, reply.of.call.stands_for.is_some()).map(Some)
                    }
                    _ => Err(Fault::new("the call gave no answer".to_owned())),
                },
                lost,
                // No judge's answer is posted by itself. On another machine
                // one from before the round's result is lost, and nobody is
                // asked again for it.
                most: ATTEMPTS,
                restored: &|_| Ok(Some(None)),
                holds: asked.holds,
                ledger: asked.ledger,
            };
            drive(&work, &mut |call, chosen, stage| {
                launch.map_or_else(
                    || Err("nobody is called again".to_owned()),
                    |launch| launch(call, chosen, stage),
                )
            })
        })?;
        match ended {
            Ended::Out(_) if launch.is_none() => return Err(altered(asked)),
            Ended::Answered(answer) => {
                return Ok(answer.map_or(End::Failed, End::Answered));
            }
            // Each failed call is on record.
            Ended::Failed(_) | Ended::Refused(_) => {}
            Ended::Out(Out::Unavailable(why)) => {
                miss(&dir, &call, (Silence::Out, &why))?;
            }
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
        self.most(name, |own| {
            below(own, name.as_bytes()) || (name.starts_with('/') && below(name.as_bytes(), own))
        })
    }

    /// The same of the file whose whole path is `name`.
    ///
    /// # Errors
    /// As [`Self::lines`].
    pub fn exactly(&self, name: &str) -> Result<usize, String> {
        self.most(name, |own| own == name.as_bytes())
    }

    /// The most lines of a file whose path `is` one of them.
    fn most(&self, name: &str, is: impl Fn(&[u8]) -> bool) -> Result<usize, String> {
        let mut most = 0;
        for tree in &self.trees {
            for path in &tree.paths {
                if !is(path.as_bytes()) {
                    continue;
                }
                let text = tree
                    .repository
                    .blob_at_commit(&tree.commit, path)
                    .map_err(|error| format!("cannot read {name}: {error}"))?
                    .unwrap_or_default();
                most = most.max(text.split_inclusive(|byte| *byte == b'\n').count());
            }
        }
        Ok(most)
    }
}
