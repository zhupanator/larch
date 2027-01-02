//! What is due in the final review of an epic (#9567), and `grand-check`, the job
//! that has its merged result checked: the repairs of a cycle, and what landed
//! after the last snapshot.
//!
//! What is due is computed from the records alone, by
//! [`going_on`](larch_core::implement_epic::going_on). The session command asks for
//! it, and moves the epic's phase.

use super::{
    GrandReviewArgs, Run, RunArgs, Verb,
    binding::{Pace, job_pace, with_forge},
    epic_driver::{
        self, answered_again, begins, count_lost, dir, filed, filing, in_turn, keep, log, lost,
        post, standing, stands, through_outages, unread, waiting, with_calls,
    },
    epic_resolution,
    epic_snapshot::{self, clones, left_by, mapped, messages, named_by, tree, trees},
    fell_short,
    landed::{self, in_git},
    lift_carry::{Bare, BareGit},
    programs::programs,
    progress, read_optional_file, relocating,
    repair_children::{self, is_kept_private},
    review_cli::ReviewClone,
    review_first::child_inputs::description,
    write_atomic,
};
use crate::review_engine_commands::{
    driving::written,
    grand::{Calls, GENERIC, WHOLE, generic, take_judgment},
    keeping::REVIEWS,
    local_findings::{Past, past},
    records::{Read, Records},
    repair_check::{Ours, since_landed},
    settling::{Begin, at_once},
    verifying::{Merged, SUBJECT},
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{
        epic_check::{Owed, Subject},
        epic_snapshot::{
            Carried, Change, Handed, Pinned, Snapshot, TreePath, kept_private,
            map::{Interface, Map},
            renamed, tree_name,
        },
        forge::{ChangeRequest, RunForge},
        going_on::{self, Action, Course, Late, Repaired, boundaries, check_place, late_place},
        grand_driver::Standing,
        grand_result::still_unseen,
        grand_review::{Reference, named},
        landed::{Landed, Landing, Sure, merged_prs, owed as unrecorded},
        lift_carry::CarryGit as _,
        phases::{Phase, Position},
        repair_children::{Searched, repaired_by, traced},
        settings::Settings,
        table::{StateTable, Step, project_of},
    },
    read_optional_text,
    review_engine::{
        call::CallId,
        conversation::Launched,
        evidence::unit_name,
        left::{Gap, Left, Open},
        material::{PrChange, revisions},
        panel::Panel,
        remedies::Choice,
        subject::{Assignment, Commit, LIMIT, Obligation, Party, Place, Revision, SEARCHES, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The work of the job as a whole: what holds it, and its lines.
pub(super) const CHECKS: &str = "checks";
/// The folder of what a check reads, in its own.
pub(super) const FROZEN: &str = "frozen";
/// The decisions that a cycle's log has.
const DECIDED: &str = "decided.txt";
/// The commits there.
const PINNED: &str = "pinned.json";

// ---- the frozen branches -----------------------------------------------

/// A target branch as one check reads it.
#[derive(Deserialize, Serialize)]
struct Target {
    pinned: Pinned,
    /// The commit that was read before.
    reviewed: Commit,
    /// What of the change since then is the epic's own. A folder of an earlier build
    /// lacks it: see [`kept`].
    #[serde(default)]
    landed: Option<Ours>,
}

/// What a folder of frozen branches holds, by the names of the day it was made.
#[derive(Deserialize, Serialize)]
struct Kept {
    /// How many changes of name the run knew of by then.
    moves: usize,
    targets: Vec<Target>,
}

/// Each target branch of the epic at one commit.
pub(super) struct Frozen {
    pub revisions: Vec<Revision>,
    /// From what was read before to now.
    pub changes: Vec<PrChange>,
    /// The folder of the trees, by the names in `revisions`.
    pub trees: PathBuf,
    /// The names are those after so many of the run's changes of name.
    pub moves: usize,
}

/// Where the trees that the check `unit` reads are checked out.
pub(super) fn code(run: &Run, unit: &Unit) -> PathBuf {
    let own = epic_snapshot::folder(run).join(unit_name(unit));
    trees(run, &own.join(FROZEN))
}

fn kept(dir: &Path) -> Result<Option<Kept>, String> {
    let path = dir.join(PINNED);
    let Some(text) = read_optional_text(&path)? else {
        return Ok(None);
    };
    let mut kept: Kept = serde_json::from_str(&text).map_err(|error| unread(&path, &error))?;
    for it in &mut kept.targets {
        // An earlier build told its readers that all of the change is the epic's, and one
        // that reads later is told the same.
        it.landed.get_or_insert_with(|| Ours {
            ranges: vec![(it.reviewed.clone(), it.pinned.head.clone())],
            is_all: true,
        });
    }
    Ok(Some(kept))
}

/// Freeze each target branch of the epic in `dir`, where the forge shows it now,
/// with what changed since `before`. A branch that isn't there is read from where
/// the epic found it. The same `dir` always gives the same commits.
///
/// # Errors
/// A branch or a commit that can't be read.
pub(super) async fn freeze(
    forge: &dyn RunForge,
    run: &Run,
    dir: &Path,
    before: &[Revision],
) -> Result<Frozen, String> {
    let moves = relocating::moves(run)?;
    let mut kept = if let Some(kept) = kept(dir)? {
        kept
    } else {
        fs::create_dir_all(dir).map_err(|error| unread(dir, &error))?;
        super::landed::name_again(forge, run).await?;
        Kept {
            moves: moves.len(),
            targets: targets(forge, run, &trees(run, dir), before).await?,
        }
    };
    let since = moves.get(kept.moves..);
    let since = since.ok_or("the run lost a change of name")?;
    let projects = kept.targets.iter().map(|it| it.pinned.project.as_str());
    let clones = clones(forge, projects, since).await;
    let trees = trees(run, dir);
    let landed = landings(run)?;
    let is_new = kept.targets.iter().any(|it| it.landed.is_none());
    let changes = in_git(|| {
        for it in &mut kept.targets {
            let bare = tree(&trees, &it.pinned, &clones)?;
            if it.landed.is_none() {
                let now = clones.get(&it.pinned.project);
                let (_, project) = now.ok_or("a project's settings were not read")?.as_ref()?;
                it.landed = Some(landed_since(&landed, project, it, &bare)?);
            }
        }
        if is_new {
            // Every reader of this folder gets the same commits, and the same words on
            // whose they are, whatever the record of the landings says later.
            let text = serde_json::to_string_pretty(&kept).map_err(|error| error.to_string())?;
            write_atomic(&dir.join(PINNED), &(text + "\n"))?;
        }
        let all = kept.targets.iter().map(|it| changed(&trees, it));
        all.collect::<Result<Vec<_>, _>>()
    })?;
    Ok(Frozen {
        revisions: revisions(&changes),
        changes,
        trees,
        moves: kept.moves,
    })
}

/// Whether `change`, which merged, is in a branch as it is frozen in `dir`. `None` where
/// no branch of its project is.
///
/// # Errors
/// The frozen branches are gone, or the commit can't be read.
pub(super) async fn had_landed(
    forge: &dyn RunForge,
    run: &Run,
    dir: &Path,
    change: &ChangeRequest,
) -> Result<Option<bool>, String> {
    let kept = kept(dir)?.ok_or_else(|| format!("{} is gone", dir.join(PINNED).display()))?;
    let moves = relocating::moves(run)?;
    let since = moves.get(kept.moves..);
    let since = since.ok_or("the run lost a change of name")?;
    let pinned: Vec<&Pinned> = kept.targets.iter().map(|it| &it.pinned).collect();
    let clones = clones(forge, pinned.iter().map(|it| it.project.as_str()), since).await;
    let project = project_of(&change.reference);
    // One that came in with another PR is there by that one's commit.
    let landed = landings(run)?;
    let commit = if landed
        .get(&change.reference)
        .is_some_and(|it| it.within.is_some())
    {
        let outer = landed.outermost(&change.reference);
        let last = outer.and_then(|it| it.last.as_ref());
        last.ok_or_else(|| format!("nobody knows the commits that brought {}", change.reference))?
    } else {
        landed::commit_of(change).unwrap_or(&change.head)
    };
    in_git(|| {
        let mut found = None;
        for pinned in pinned {
            let now = clones.get(&pinned.project);
            let (_, now) = now.ok_or("a project's settings were not read")?.as_ref()?;
            if project != Some(now.as_str()) {
                continue;
            }
            let bare = tree(&trees(run, dir), pinned, &clones)?;
            let commit = (bare.read(commit)).ok_or_else(|| {
                format!("the commit {commit} of {} can't be read", change.reference)
            })?;
            if BareGit::open(&bare)?.is_ancestor(&commit, pinned.head.as_str())? {
                return Ok(Some(true));
            }
            found = Some(false);
        }
        Ok(found)
    })
}

async fn targets(
    forge: &dyn RunForge,
    run: &Run,
    trees: &Path,
    before: &[Revision],
) -> Result<Vec<Target>, String> {
    let mut all = Vec::new();
    let landed = landings(run)?;
    let lost = landed.landings.iter().filter(|it| it.within.is_none());
    let is_unseen = |it: &Landing| {
        // The forge never told the branch of some.
        let is_named = !matches!(it.branch.as_str(), "" | "-");
        is_named && landed.target(it.project(), &it.branch).is_none()
    };
    let mut lost = lost.filter(|it| match &it.sure {
        Sure::Unknown(why) => why == landed::GONE || is_unseen(it),
        _ => false,
    });
    if let Some(lost) = lost.next() {
        // No tree that is known has it, so nobody can check it.
        return Err(format!(
            "nobody knows which commits {} landed in {}, so no check can read them: see that the forge shows that branch and run `landed`, which reads it again",
            lost.pr, lost.branch
        ));
    }
    for target in &landed.targets {
        let (project, branch) = (&target.project, &target.branch);
        let found = forge.branch(project, branch).await;
        let found = found.map_err(|error| format!("{project} {branch}: {error}"))?;
        let mut pinned = Pinned {
            project: project.clone(),
            branch: branch.clone(),
            start: Commit::new(&target.start)?,
            head: Commit::new(found.as_ref().map_or(&target.seen, |it| &it.head))?,
        };
        let known = before.iter().find(|it| it.of == pinned.tree());
        if let Some(known) = known {
            pinned.start = known.base.clone();
            if found.is_none() && !is_later(forge, trees, (&pinned, &landed), &known.head).await? {
                pinned.head = known.head.clone();
            }
        }
        let reviewed = known.map_or_else(|| pinned.start.clone(), |it| it.head.clone());
        all.push(Target {
            pinned,
            reviewed,
            landed: None,
        });
    }
    Ok(all)
}

/// Whether the commit that is `pinned` of a branch that is gone came after `read`.
///
/// # Errors
/// Neither holds the other: what `landed` there since isn't in what was read.
async fn is_later(
    forge: &dyn RunForge,
    trees: &Path,
    (pinned, landed): (&Pinned, &Landed),
    read: &Commit,
) -> Result<bool, String> {
    let clones = clones(forge, std::iter::once(pinned.project.as_str()), &[]).await;
    in_git(|| {
        let bare = tree(trees, pinned, &clones)?;
        let (of, head) = (pinned.tree(), pinned.head.as_str());
        let read = (bare.find(read.as_str())?)
            .ok_or_else(|| format!("the commit {read} of {of} can't be read"))?;
        let git = BareGit::open(&bare)?;
        let is_later = git.is_ancestor(&read, head)?;
        if !is_later && !git.is_ancestor(head, &read)? {
            let own = on_branch(landed, &pinned.project, &pinned.branch);
            let own = own.filter(|it| it.last.as_deref() == Some(head));
            let own: Vec<&str> = own.map(|it| it.pr.as_str()).collect();
            return Err(format!(
                "{of} is gone, and its commits {read}, which was read before, and {head} ({}) don't hold each other",
                own.join(", ")
            ));
        }
        Ok(is_later)
    })
}

/// The landings in `branch` of `project` itself, not those that came in with another.
fn on_branch<'a>(
    landed: &'a Landed,
    project: &'a str,
    branch: &'a str,
) -> impl Iterator<Item = &'a Landing> {
    let all = landed.landings.iter().filter(|it| it.within.is_none());
    all.filter(move |it| (it.project(), it.branch.as_str()) == (project, branch))
}

/// What the epic landed in the branch `of`, which its project calls `project` now, since
/// it was read before.
///
/// # Errors
/// Commits that can't be read or compared now.
fn landed_since(landed: &Landed, project: &str, of: &Target, bare: &Bare) -> Result<Ours, String> {
    let git = BareGit::open(bare)?;
    let mut ours = Ours {
        ranges: Vec::new(),
        is_all: true,
    };
    for landing in on_branch(landed, project, &of.pinned.branch) {
        let commit = landing.last.as_ref().map(|it| bare.find(it)).transpose()?;
        let Some(commit) = commit.flatten() else {
            // Nobody knows what of the branch it is.
            ours.is_all = false;
            continue;
        };
        if git.is_ancestor(&commit, of.reviewed.as_str())? {
            continue;
        }
        match landing.range() {
            None => ours.is_all = false,
            Some((before, last)) => {
                if git.is_ancestor(&commit, of.pinned.head.as_str())? {
                    ours.ranges.push((Commit::new(before)?, Commit::new(last)?));
                    ours.is_all &= landing.is_whole();
                }
            }
        }
    }
    Ok(ours)
}

/// What changed in the branch `of` since it was read before, by its tree in `trees`.
fn changed(trees: &Path, of: &Target) -> Result<PrChange, String> {
    let now = of.pinned.revision();
    let reviewed = Revision {
        head: of.reviewed.clone(),
        ..now.clone()
    };
    let ours = of.landed.as_ref().ok_or("nobody has told what landed")?;
    let runner = programs();
    let clone = ReviewClone::new(&trees.join(&now.of), &runner);
    let runtime = LarchRuntime::new().map_err(|error| error.to_string())?;
    runtime.block_on(since_landed(&clone, (&reviewed, &now), ours))
}

fn landings(run: &Run) -> Result<Landed, String> {
    landed::of_run(run)?.ok_or_else(|| "an epic of protocol 2 has no final review".to_owned())
}

// ---- what is due -------------------------------------------------------

/// A thing that `grand-check` does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Work {
    /// Check the repairs of the cycle, and post what the check found.
    Repairs,
    /// Check these PRs, which landed after the last snapshot.
    Late { number: usize, prs: Vec<String> },
    /// See that each finding of this round or check has its child. While a round
    /// searches, `grand-review` does it for the check of the cycle before.
    File(Place),
}

/// All that the epic's review has on record, by the names of today.
struct Known {
    read: Read,
    /// The snapshot of the last search.
    last: Option<Snapshot>,
    /// The cycle where the epic stands by its record.
    stands: u8,
    table: StateTable,
    moved: BTreeSet<Reference>,
    searched: Searched,
    late: Vec<Late>,
    ended: Option<Position>,
}

/// Where the epic's review stands and what is due, by its records alone.
///
/// # Errors
/// Records that can't be read, or don't follow from each other.
pub(super) fn course(run: &Run) -> Result<Course, String> {
    Known::of(run)?.review().course()
}

/// [`course`] for a caller that has the forge, and what became of each finding:
/// `gone` is what [`repair_children::moved_out`] gave it.
///
/// # Errors
/// As [`course`].
pub(super) fn course_with(
    run: &Run,
    gone: BTreeSet<Reference>,
) -> Result<(Course, Vec<String>), String> {
    let known = Known::with(run, gone)?;
    let findings = traced(
        &known.read.findings,
        &known.table,
        &known.read.verified,
        &super::epic_resolution::ledger(run)?,
    )?;
    Ok((known.review().course()?, findings))
}

/// What `grand-check` has to do for `run`, in the phases after a cycle's search.
///
/// # Errors
/// As [`course`].
pub(super) fn works(run: &Run) -> Result<Vec<Work>, String> {
    Known::of(run)?.works(run)
}

/// The checks whose findings still have to become children of `cycle`, which
/// searches meanwhile.
///
/// # Errors
/// As [`course`].
pub(super) fn unfiled(run: &Run, cycle: u8) -> Result<Vec<Place>, String> {
    if cycle == 1 {
        return Ok(Vec::new());
    }
    let due = course(run)?.due.into_iter();
    let places = due.filter_map(|it| match it {
        Action::Repair(place) if matches!(place.unit, Unit::Repairs { .. }) => Some(place),
        _ => None,
    });
    Ok(places.collect())
}

/// What `cycle`, the last one, hands on to the next: what is still serious, and each
/// standing disagreement. Its repairs were checked, and nothing of it is unread.
///
/// # Errors
/// As [`course`].
pub(super) fn handed_on(run: &Run, cycle: u8) -> Result<Left, String> {
    let known = Known::of(run)?;
    let snapshot = known.last.as_ref().filter(|it| it.cycle() == cycle);
    let snapshot = snapshot.ok_or_else(|| format!("cycle {cycle} is not the last one"))?;
    let rounds = epic_snapshot::with_records(run, |records| past(&records.before(None)?))?;
    let (reviewer, assignment) = (Party::new(GENERIC)?, Assignment::new(WHOLE)?);
    let gaps = unseen(run, &rounds)?.into_iter().map(|(what, why)| Gap {
        reviewer: reviewer.clone(),
        assignment: assignment.clone(),
        what: Some(what),
        why,
    });
    let gaps = gaps.collect();
    let (mut place, mut disagreements) = (None, Vec::new());
    for one in rounds {
        match &one.settlement.place.unit {
            Unit::Epic { cycle: of } if *of == cycle => {
                place = Some(one.settlement.place.clone());
            }
            Unit::Repairs { cycle: of, .. } if *of == cycle => {}
            _ => continue,
        }
        disagreements.extend(one.disagreements()?);
    }
    let open = known.review().harms().into_iter().map(|harm| {
        Ok(Open {
            why: harm.told(),
            item: if harm.private {
                kept_private(&harm.defect)?
            } else {
                harm.defect
            },
            severity: harm.severity,
            changed: Vec::new(),
        })
    });
    Ok(Left {
        place: place.ok_or_else(|| format!("cycle {cycle} has no round"))?,
        revisions: snapshot.revisions.iter().map(Pinned::revision).collect(),
        repairs: Vec::new(),
        disagreements,
        open: open.collect::<Result<_, String>>()?,
        gaps,
    })
}

/// What nobody has examined by the end of the last search of `rounds`, each with what was
/// missing.
fn unseen(run: &Run, rounds: &[Past]) -> Result<Vec<(Obligation, String)>, String> {
    let mut searches = rounds.iter().map(|it| &it.claims);
    let last = searches.rfind(|it| matches!(it.place.unit, Unit::Epic { .. }));
    let Some(last) = last else {
        return Ok(Vec::new());
    };
    let carried = |cycle: u8| {
        let frozen = epic_snapshot::of_cycle(run, cycle)?;
        Ok::<_, String>(frozen.map_or_else(Vec::new, |it| it.0.gathered.carried))
    };
    let (handed, before, read) = match last.place.unit {
        Unit::Epic { cycle } if cycle > 1 => {
            let read = epic_snapshot::mapped(run, cycle, &relocating::moves(run)?);
            (carried(cycle)?, carried(cycle - 1)?, read.ok())
        }
        _ => (Vec::new(), Vec::new(), None),
    };
    // Where nobody can tell, both names stay.
    let is_same = |it: &Carried| (read.as_ref()).is_some_and(|(of, map)| it.names_same(of, map));
    let generic = generic(&Panel::shipped()?)?;
    Ok(still_unseen(last, &generic, (&handed, &before), &is_same))
}

/// A line for each thing of `run`'s epic that a search should have examined and nobody
/// could. Only the operator may read them.
///
/// # Errors
/// Records that can't be read.
pub(super) fn named_unseen(run: &Run) -> Result<Vec<String>, String> {
    let rounds = epic_snapshot::with_records(run, |records| past(&records.before(None)?))?;
    let told = unseen(run, &rounds)?.into_iter().map(|(what, why)| {
        let what = match what {
            Obligation::Requirement(id) => format!("requirement {id}"),
            Obligation::Interface(name) => format!("interface {name}"),
            Obligation::Carried(id) => format!("item {id}"),
        };
        let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("{what}: {why}")
    });
    Ok(told.collect())
}

/// A line for each smaller defect that a check saw beside the repairs of `run`'s epic.
/// Only the operator may read them.
///
/// # Errors
/// Records that can't be read.
pub(super) fn named_smaller(run: &Run) -> Result<Vec<String>, String> {
    let verified = epic_snapshot::with_records(run, |records| Ok(records.read()?.verified))?;
    Ok(verified.into_iter().flat_map(|it| it.noted).collect())
}

/// How each settled round and check of `cycle` was settled, and each of what ends the
/// epic: a line for the log.
fn settlings(run: &Run, cycle: u8) -> Result<Vec<String>, String> {
    epic_snapshot::with_records(run, |records| {
        let mut all = Vec::new();
        for before in records.every()? {
            let (Unit::Epic { cycle: of } | Unit::Repairs { cycle: of, .. }) = before.place.unit
            else {
                all.push(format!("{}: {}", before.place, before.held()?.line()));
                continue;
            };
            if of == cycle {
                all.push(format!("{}: {}", before.place, before.held()?.line()));
            }
        }
        Ok(all)
    })
}

/// Log each decision of `cycle`, the newest one, with its figures, once.
///
/// # Errors
/// As [`course`], and a file that can't be written.
pub(super) fn log_decided(run: &Run, cycle: u8) -> Result<(), String> {
    let path = dir(run, cycle).join(DECIDED);
    let mut told = read_optional_file(&path)?;
    let known = Known::of(run)?;
    if known.cycle() != cycle {
        return Ok(());
    }
    let decided = known.review().course()?.decided.into_iter();
    let decided = decided.filter(|(place, _)| {
        matches!(place.unit,
            Unit::Epic { cycle: of } | Unit::Repairs { cycle: of, .. } if of == cycle)
    });
    let settled = settlings(run, cycle)?.into_iter();
    for line in settled.chain(decided.map(|(_, line)| line)) {
        if !told.lines().any(|it| it == line) {
            log(run, cycle, &line)?;
            told.push_str(&line);
            told.push('\n');
            write_atomic(&path, &told)?;
        }
    }
    Ok(())
}

impl Known {
    fn of(run: &Run) -> Result<Self, String> {
        Self::with(run, repair_children::moved_out(run)?)
    }

    /// `gone` are the findings whose children were moved out of the epic.
    fn with(run: &Run, gone: BTreeSet<Reference>) -> Result<Self, String> {
        let moves = relocating::moves(run)?;
        let mut snapshots = Vec::new();
        for cycle in 1..=LIMIT {
            if epic_snapshot::searched(run, cycle) != cycle {
                break;
            }
            let Some((snapshot, _)) = epic_snapshot::of_cycle(run, cycle)? else {
                break;
            };
            snapshots.push(renamed(&snapshot, &moves)?);
        }
        let searched = epic_snapshot::searched_prs(&snapshots);
        let last = snapshots.pop();
        let (table, landed) = (run.table()?, landings(run)?);
        let owed = unrecorded(&table, &landed).into_iter();
        let all = landed.landings.iter();
        let all = all.map(|it| (it.step.clone(), it.pr.clone())).chain(owed);
        // The check of an operation reads its children. A note has none, and its own
        // review can end with a repair that nobody read.
        let state = epic_resolution::ledger(run)?.state()?;
        let all_series = state.series.iter().flatten();
        let notes = all_series.flat_map(|it| &it.operations);
        let notes = notes.filter(|it| it.choice == Choice::Document);
        let notes: BTreeSet<u16> = notes.map(|it| it.number).collect();
        let is_read = |one: &Reference| one.cycle > LIMIT && !notes.contains(&one.round);
        let is_remedy = |step: &str| {
            let Some(step) = table.get(step) else {
                return false;
            };
            // What a remedy left of its issue is checked with it.
            let issue = step.issue.as_deref();
            let shared = issue.filter(|_| repaired_by(step).is_empty());
            let shared = shared.map_or_else(Vec::new, |it| table.sharing(it));
            let mut all = shared.into_iter().chain([step]).flat_map(repaired_by);
            all.any(|it| is_read(&it))
        };
        let late = all.filter(|(step, pr)| last.is_some() && !searched.has(pr) && !is_remedy(step));
        let late = late.map(|(step, pr)| Late { pr, step }).collect();
        let at = progress::of_run(run)?.map(|it| it.position);
        epic_snapshot::with_records(run, |records| {
            Ok(Self {
                read: records.read()?,
                last,
                stands: at.map_or(0, |at| at.cycle),
                moved: gone,
                searched,
                late,
                ended: at.filter(|at| matches!(at.phase, Phase::Resolution | Phase::Closing)),
                table,
            })
        })
    }

    fn cycle(&self) -> u8 {
        let last = self.last.as_ref().map_or(0, Snapshot::cycle);
        // A snapshot is there before its cycle begins, and the last cycle has none.
        if self.stands > SEARCHES {
            self.stands
        } else {
            last
        }
    }

    /// Each target branch as it was last read before the check of `place`: by the search
    /// before it, or by the check of the last cycle when nothing was searched since.
    fn read_before(&self, place: &Place, last: &Snapshot) -> Vec<Revision> {
        let mut checks = self.read.verified.iter().rev();
        let before = checks.find(|it| match it.place.unit {
            Unit::Repairs { cycle, .. } => last.cycle() <= cycle && cycle < self.cycle(),
            _ => false,
        });
        let is_late = matches!(place.unit, Unit::Closing { .. });
        before.filter(|_| !is_late).map_or_else(
            || last.revisions.iter().map(Pinned::revision).collect(),
            |it| it.revisions.clone(),
        )
    }

    fn review(&self) -> going_on::Review<'_> {
        going_on::Review {
            cycle: self.cycle(),
            rounds: &self.read.rounds,
            findings: &self.read.findings,
            verified: &self.read.verified,
            table: &self.table,
            moved: &self.moved,
            searched: &self.searched,
            late: &self.late,
            late_checked: &self.read.late_checked,
            ended: self.ended,
        }
    }

    fn works(&self, run: &Run) -> Result<Vec<Work>, String> {
        let mut works = Vec::new();
        let cycle = self.cycle();
        let unit = check_place(&run.epic(), cycle).unit;
        // Its record is there before its findings are posted.
        if self.read.verified.iter().any(|it| it.place.unit == unit) {
            let stand = standing(run, &dir(run, cycle), &unit_name(&unit))?;
            if stand.is_none_or(|it| !it.done) {
                works.push(Work::Repairs);
            }
        }
        for action in self.review().course()?.due {
            match action {
                Action::Verify { .. } => works.push(Work::Repairs),
                Action::CheckLate(prs) => works.push(Work::Late {
                    number: self.read.late_checked.len() + 1,
                    prs,
                }),
                Action::Repair(place) => works.push(Work::File(place)),
                Action::Freeze { .. }
                | Action::Search { .. }
                | Action::Wait(_)
                | Action::Resolve(_) => {}
            }
        }
        Ok(works)
    }

    /// The check of `place`, with what it reads. One that began reads what it
    /// began with.
    fn ready(&self, run: &Run, place: Place, late: &[String]) -> Result<Ready, String> {
        let folder = epic_snapshot::folder(run);
        let own = folder.join(unit_name(&place.unit));
        let trees = own.join(FROZEN);
        let begun = written::<Subject>(&own.join(SUBJECT))?;
        if begun.is_none() && trees.exists() {
            // Nobody has read them, and more can have landed since.
            fs::remove_dir_all(&trees).map_err(|error| unread(&trees, &error))?;
        }
        let last = self.last.as_ref().ok_or("no cycle has a snapshot")?;
        let before = self.read_before(&place, last);
        let frozen = with_forge(&run.epic(), async |forge, _| {
            freeze(forge, run, &trees, &before).await
        })?;
        let mut moves = relocating::moves(run)?;
        let maps = (1..=last.cycle()).map(|cycle| mapped(run, cycle, &moves));
        let mut maps = maps.collect::<Result<Vec<_>, _>>()?;
        moves.truncate(frozen.moves);
        let subject = if let Some(subject) = begun {
            subject
        } else {
            // A cycle's map names only what its own snapshot touched. The last word
            // on an interface counts.
            let mut interfaces = BTreeMap::new();
            for one in maps.iter().flat_map(|(_, map)| map.interfaces.all()) {
                interfaces.insert(one.name.clone(), renamed(one, &moves)?);
            }
            let interfaces: Vec<Interface> = interfaces.into_values().collect();
            self.subject(run, (place, late), &frozen, &interfaces)?
        };
        let (snapshot, map) = maps.pop().ok_or("no cycle has a map")?;
        let map = renamed(&map, &moves)?;
        Ok(Ready {
            subject,
            snapshot: renamed(&snapshot, &moves)?,
            map,
            frozen,
            moves,
        })
    }

    fn subject(
        &self,
        run: &Run,
        (place, late): (Place, &[String]),
        frozen: &Frozen,
        interfaces: &[Interface],
    ) -> Result<Subject, String> {
        let mut subject = Subject {
            revisions: frozen.revisions.clone(),
            repairs: Vec::new(),
            owed: Vec::new(),
            prs: late.to_vec(),
            left: Vec::new(),
            leaves: Vec::new(),
            paths: BTreeMap::new(),
            described: BTreeMap::new(),
            kept: false,
            only_repairs: place.reads_only_repairs(),
            place,
        };
        let landed = landings(run)?;
        let Unit::Repairs { cycle, .. } = subject.place.unit else {
            let mut works = Vec::new();
            let mut is_whole = true;
            for Late { pr, step } in self.late.iter().filter(|it| late.contains(&it.pr)) {
                let read = in_git(|| touched(&landed, frozen, step, std::slice::from_ref(pr)));
                let read = read.map_err(|why| {
                    format!("nobody can check {pr}, which landed late: {why}. Once the forge shows it, run this again")
                })?;
                if late.len() > 1 {
                    subject.paths.insert(pr.clone(), read);
                }
                is_whole &= landed.outermost(pr).is_some_and(Landing::is_whole);
                works.push((step.as_str(), pr.as_str()));
            }
            if !is_whole {
                // What nobody knows of one can lie in any file.
                subject.paths.clear();
            }
            (subject.left, subject.leaves) = left(run, &self.table, &landed, &works)?;
            subject.kept = is_any_kept(run, works.iter().map(|(step, _)| *step))?;
            subject.described = described(run, &subject.prs)?;
            with_messages(
                &mut subject.described,
                self.last.as_ref(),
                (&landed, frozen),
            )?;
            return Ok(subject);
        };
        let mut works: Vec<(&Step, &String)> = Vec::new();
        let review = self.review();
        for step in review.repairs(cycle) {
            let parts = going_on::parts(&self.table, step);
            let prs: BTreeSet<String> = (parts.iter())
                .flat_map(|it| merged_prs(it).cloned())
                .collect();
            let prs: Vec<String> = prs.into_iter().collect();
            let changed = if prs.is_empty() {
                Vec::new()
            } else {
                let paths = in_git(|| touched(&landed, frozen, &step.name, &prs));
                let paths = paths
                    .as_ref()
                    .map(|all| all.iter().map(|it| (it, 0)).collect());
                let paths: Result<BTreeMap<&TreePath, usize>, &str> = paths.map_err(String::as_str);
                boundaries(interfaces, paths.as_ref().map_err(|why| *why), &[])
            };
            let owed = repaired_by(step).into_iter();
            let owed = owed.filter(|it| !self.moved.contains(it));
            let disputed = fell_short::disputed(run, step)?;
            subject.owed.extend(owed.map(|finding| {
                let told = named(&self.read.findings, &finding).and_then(|it| it.told.as_ref());
                let is_told = told.is_some_and(|it| !it.fell_short.is_empty());
                Owed {
                    disputed: disputed.clone().filter(|_| is_told),
                    finding,
                    step: step.name.clone(),
                }
            }));
            let private = is_any_kept(run, parts.iter().map(|it| it.name.as_str()))?;
            works.extend(
                parts
                    .into_iter()
                    .flat_map(|it| merged_prs(it).map(move |pr| (it, pr))),
            );
            subject.repairs.push(Repaired {
                step: step.name.clone(),
                prs,
                boundaries: changed,
                private,
            });
        }
        let works = works.iter().map(|(it, pr)| (it.name.as_str(), pr.as_str()));
        (subject.left, subject.leaves) =
            left(run, &self.table, &landed, &works.collect::<Vec<_>>())?;
        // A repair can lie in what another PR says of itself.
        subject.described = described(run, landed.landings.iter().map(|it| &it.pr))?;
        with_messages(
            &mut subject.described,
            self.last.as_ref(),
            (&landed, frozen),
        )?;
        Ok(subject)
    }

    /// Whether the record of a late landing tells no commit of it.
    fn is_unsure(&self, run: &Run) -> Result<bool, String> {
        let landed = landings(run)?;
        let mut late = self.late.iter().filter_map(|it| landed.get(&it.pr));
        Ok(late.any(|it| it.within.is_none() && it.range().is_none()))
    }
}

/// Whether the review of one of `steps` is kept on this machine.
pub(super) fn is_any_kept<'a>(
    run: &Run,
    steps: impl IntoIterator<Item = &'a str>,
) -> Result<bool, String> {
    let (table, epic) = (run.table()?, run.epic());
    with_forge(&epic, async |forge, _| {
        for step in steps.into_iter().filter_map(|it| table.get(it)) {
            if is_kept_private(forge, (&epic, Some(run)), (&table, step)).await? {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// What the reviews left of the steps in `works`, each with its PRs, the repairs that
/// nobody checked first. Then what they left without a repair, which is settled.
pub(super) fn left(
    run: &Run,
    table: &StateTable,
    landed: &Landed,
    works: &[(&str, &str)],
) -> Result<(Vec<Carried>, Vec<Carried>), String> {
    let steps: BTreeSet<&str> = works.iter().map(|(step, _)| *step).collect();
    let rest = with_forge(&run.epic(), async |forge, _| {
        let mut rest = Vec::new();
        for step in steps.into_iter().filter_map(|it| table.get(it)) {
            rest.extend(left_by(forge, run, step).await?);
        }
        Ok(rest)
    })?;
    let mut all = Vec::new();
    for landing in works.iter().filter_map(|(_, pr)| landed.get(pr)) {
        all.extend(named_by(run, landing)?);
    }
    all.extend(rest);
    for one in &mut all {
        let own = works
            .iter()
            .filter(|(step, _)| one.step.as_deref() == Some(*step));
        one.prs = own.map(|(_, pr)| (*pr).to_owned()).collect();
    }
    // Two PRs of a step name the same.
    let mut seen = BTreeSet::new();
    all.retain(|it| seen.insert(it.id.clone()));
    all.sort_by_key(|it| !matches!(it.what, Handed::Repair(_)));
    Ok(all.into_iter().partition(|it| !it.is_leave()))
}

/// Add to each of `described` the messages of its commits, as the trees in `frozen`
/// have them, but for the PRs whose messages `snapshot` has.
///
/// # Errors
/// A tree that is not as it was made.
pub(super) fn with_messages(
    described: &mut BTreeMap<String, String>,
    snapshot: Option<&Snapshot>,
    (landed, frozen): (&Landed, &Frozen),
) -> Result<(), String> {
    let known = snapshot.map_or(&[][..], |it| &it.told);
    // A snapshot of an older build has no messages.
    for one in snapshot.iter().flat_map(|it| &it.gathered.changes) {
        if !known.iter().any(|it| it.pr == one.pr) && !described.contains_key(&one.pr) {
            described.insert(one.pr.clone(), one.description.clone());
        }
    }
    in_git(|| {
        for (pr, text) in described {
            if known.iter().any(|it| it.pr == *pr) {
                continue;
            }
            let Some(landing) = landed.get(pr) else {
                text.push_str("\n\n# Its commits are in no record of a landing\n");
                continue;
            };
            let of = tree_name(landing.project(), &landing.branch);
            let bare = match frozen.revisions.iter().find(|it| it.of == of) {
                Some(it) => Some(frozen_tree(frozen, landing.project(), it)?),
                None => None,
            };
            text.push_str(&messages(landing, bare.as_ref()));
        }
        Ok(())
    })
}

/// The tree of `revision` in `frozen`, which is there already.
fn frozen_tree(frozen: &Frozen, project: &str, revision: &Revision) -> Result<Bare, String> {
    let made = Err("the tree is not as it was made");
    let to = frozen.trees.join(&revision.of);
    Bare::checked_out((made, project), &to, revision.head.as_str())
}

/// The title and description of each of `prs`, by its reference.
///
/// # Errors
/// One that can't be read.
pub(super) fn described<'a>(
    run: &Run,
    prs: impl IntoIterator<Item = &'a String>,
) -> Result<BTreeMap<String, String>, String> {
    with_forge(&run.epic(), async |forge, _| {
        let mut all = BTreeMap::new();
        for pr in prs {
            let change = forge.read_change(pr).await;
            let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
            all.insert(pr.clone(), description(&change.title, &change.description));
        }
        Ok(all)
    })
}

/// The paths that `prs` of `step` changed, by the frozen trees.
///
/// # Errors
/// Why nobody can tell them.
pub(super) fn touched(
    landed: &Landed,
    frozen: &Frozen,
    step: &str,
    prs: &[String],
) -> Result<BTreeSet<TreePath>, String> {
    let mut all = BTreeSet::new();
    for pr in prs {
        // One that came in with another PR is known by that one's change.
        let landing = landed.outermost(pr);
        let landing = landing.ok_or_else(|| format!("{pr} has no record of its landing"))?;
        if landing.range().is_none() {
            return Err(format!("nobody knows the commits of {}", landing.pr));
        }
        let project = landing.project();
        let of = tree_name(project, &landing.branch);
        let revision = frozen.revisions.iter().find(|it| it.of == of);
        let revision = revision.ok_or_else(|| format!("{of} was not read"))?;
        let bare = frozen_tree(frozen, project, revision)?;
        let git = BareGit::open(&bare)?;
        let change = Change::of(&git, (landed, landing), step, "", revision.head.as_str())?;
        all.extend(change.paths.into_iter().map(|it| it.path));
    }
    Ok(all)
}

// ---- the job -----------------------------------------------------------

/// Gives calls for the reviewers of a cycle to an act, real ones or a test's: the
/// folder that a call reads, what lets a batch begin, and the launches that count
/// as failed.
pub(super) type With<'a> = &'a dyn Fn(
    &(dyn Fn(&CallId) -> Result<PathBuf, String> + Sync),
    &Begin<'_>,
    &[Launched],
    &mut dyn FnMut(&Calls<'_>),
) -> Result<(), String>;

/// `grand-check`: all of [`works`], as far as it goes.
///
/// # Errors
/// Refuses an epic that still searches, and a launch that no check named. What
/// holds a check is kept for the session.
pub fn check(args: &GrandReviewArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let panel = Panel::shipped()?;
    let with = |trees: &(dyn Fn(&CallId) -> Result<PathBuf, String> + Sync),
                begin: &Begin<'_>,
                lost: &[Launched],
                act: &mut dyn FnMut(&Calls<'_>)| {
        let cycle = place_of(&run)?.cycle;
        with_calls(&run, (cycle, &panel), trees, (begin, lost), |calls| {
            act(calls);
            Ok(())
        })
    };
    check_at(args, &with, &job_pace(), &Run::settings()?)
}

fn place_of(run: &Run) -> Result<Position, String> {
    let at = progress::of_run(run)?.map(|it| it.position);
    at.filter(|at| {
        matches!(
            at.phase,
            Phase::Repairs | Phase::Resolution | Phase::Closing
        )
    })
    .ok_or_else(|| "nothing is checked before a cycle's search is over".to_owned())
}

pub(super) fn check_at(
    args: &GrandReviewArgs,
    with: With<'_>,
    pace: &Pace,
    settings: &Settings,
) -> Verb {
    let run = Run::open(&args.run)?;
    let at = place_of(&run)?;
    let (dir, _held) = in_turn(&run, at.cycle)?;
    if !args.lost.is_empty() {
        return count_lost(&run, &dir, CHECKS, &args.lost);
    }
    // From here on the driver can be asked, in the closing too.
    keep(&run, &dir, CHECKS, Standing::asking(Vec::new()))?;
    let job = Job {
        run: &run,
        cycle: at.cycle,
        dir: &dir,
        pace,
    };
    let of = (at.cycle, dir.as_path());
    let now = through_outages(&run, of, CHECKS, pace, |before| {
        job.goes(with, settings, before)
    });
    stands(&run, (at.cycle, &dir), CHECKS, now)
}

struct Job<'a> {
    run: &'a Run,
    cycle: u8,
    dir: &'a Path,
    pace: &'a Pace,
}

impl Job<'_> {
    fn goes(
        &self,
        with: With<'_>,
        settings: &Settings,
        before: &BTreeSet<String>,
    ) -> Result<Standing, String> {
        let run = self.run;
        self.recorded()?;
        let mut known = Known::of(run)?;
        if known.is_unsure(run)? {
            // The forge may show by now what it didn't then.
            let run = run.dir.clone();
            let _ = landed::landed(&RunArgs { run });
            known = Known::of(self.run)?;
        }
        if known.cycle() != self.cycle {
            let last = known.cycle();
            return Err(format!(
                "the epic is in cycle {}, and its records are of cycle {last}",
                self.cycle
            ));
        }
        let mut files = Vec::new();
        let mut checks = Vec::new();
        for work in known.works(run)? {
            let epic = run.epic();
            match work {
                Work::File(place) => files.push(place),
                Work::Repairs => {
                    checks.push(known.ready(run, check_place(&epic, self.cycle), &[])?);
                }
                Work::Late { number, prs } => {
                    checks.push(known.ready(run, late_place(&epic, number), &prs)?);
                }
            }
        }
        let mut works: Vec<String> = files.iter().map(filing).collect();
        let mut ends = at_once(&files, |place| {
            filed(run, place, (self.dir, &filing(place)), self.pace, None)
        });
        if !checks.is_empty() {
            let trees = |call: &CallId| {
                let own = checks.iter().find(|it| it.subject.place == call.place);
                let own = own.map(|it| it.frozen.trees.clone());
                own.ok_or_else(|| format!("{call} is of no check here"))
            };
            let begin = begins(run, settings, self.pace, self.cycle);
            works.extend(checks.iter().map(|it| unit_name(&it.subject.place.unit)));
            with(&trees, &begin, &lost(self.dir)?, &mut |calls| {
                ends.extend(at_once(&checks, |one| one.goes(self, calls)));
            })?;
        }
        let mut whole = Standing::over();
        let mut why = Vec::new();
        let mut others = false;
        for (of, end) in works.iter().zip(ends) {
            let now = end.unwrap_or_else(|why| Standing::held(&why, Vec::new()));
            let mut now = answered_again(of, before, now);
            whole.done &= now.done;
            whole.uncertain.append(&mut now.uncertain);
            whole.lines.append(&mut now.lines);
            if now.outage {
                // What it asked the driver meanwhile stays open.
                whole.outage = true;
                why.extend(now.held);
                continue;
            }
            others |= now.held.is_some();
            why.extend(now.held.take());
            keep(run, self.dir, of, now)?;
        }
        whole.outage &= !others;
        whole.held = (!why.is_empty()).then(|| why.join("; "));
        Ok(whole)
    }

    /// See that each landing is on record: what is due follows from them.
    fn recorded(&self) -> Result<(), String> {
        let owed = || Ok::<_, String>(unrecorded(&self.run.table()?, &landings(self.run)?));
        if owed()?.is_empty() {
            return Ok(());
        }
        let lines = with_forge(&self.run.epic(), async |forge, _| {
            landed::record_owed(forge, self.run).await
        })?;
        if owed()?.is_empty() {
            Ok(())
        } else {
            Err(lines.join("; "))
        }
    }
}

/// A check with all that it reads, by the names of the day when it was frozen.
struct Ready {
    subject: Subject,
    snapshot: Snapshot,
    map: Map,
    frozen: Frozen,
    /// The changes of name until then.
    moves: Vec<(String, String)>,
}

impl Ready {
    fn goes(&self, job: &Job<'_>, calls: &Calls<'_>) -> Result<Standing, String> {
        let (run, place) = (job.run, &self.subject.place);
        let folder = epic_snapshot::folder(run);
        let merged = Merged {
            records: &Records {
                folder: &folder,
                root: &folder.join(REVIEWS),
                moves: &self.moves,
                epic: &place.subject,
            },
            panel: &Panel::shipped()?,
            snapshot: &self.snapshot,
            map: &self.map,
            changes: &self.frozen.changes,
            trees: &self.frozen.trees,
            described: &self.subject.described,
        };
        let is_late = matches!(place.unit, Unit::Closing { .. });
        let stand = if is_late {
            merged.late(&self.subject, calls)?.err()
        } else {
            merged.verify(&self.subject, calls)?.err()
        };
        if let Some(stand) = stand {
            return waiting(run, &stand);
        }
        if !is_late {
            // No child repairs what a focused check finds, so nobody is told it here.
            post(run, &check_place(&run.epic(), job.cycle))?;
        }
        Ok(Standing::over())
    }
}

/// Take the driver's `answer` to the question `name` of the check `unit`.
///
/// # Errors
/// Its fault, in words for the driver.
pub(super) fn judged(run: &Run, unit: &Unit, name: &str, answer: &str) -> Result<(), String> {
    let folder = epic_snapshot::folder(run);
    let own = folder.join(unit_name(unit));
    let not_asked = || format!("`{name}` is not asked");
    let subject = written::<Subject>(&own.join(SUBJECT))?.ok_or_else(not_asked)?;
    let kept = kept(&own.join(FROZEN))?.ok_or_else(not_asked)?;
    let mut moves = relocating::moves(run)?;
    moves.truncate(kept.moves);
    let records = Records {
        folder: &folder,
        root: &folder.join(REVIEWS),
        moves: &moves,
        epic: &subject.place.subject,
    };
    take_judgment(&records, &subject.place, name, answer)
}

/// Whether a check is under way that the driver may be asked about.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn is_checking(run: &Run, cycle: u8) -> Result<bool, String> {
    let stand = standing(run, &epic_driver::dir(run, cycle), CHECKS)?;
    Ok(stand.is_some_and(|it| !it.done))
}
