//! `epic-snapshot` (#9562): what a cycle of the review of a whole epic reads,
//! frozen. Its map comes with the driver's answer.
//!
//! The rules live in [`larch_core::implement_epic::epic_snapshot`]. This module
//! reads the forge, checks the frozen trees out and keeps the records in the
//! folder `epic-review` of the loop, which all its sessions share. They hold
//! text of every project of the epic, so they stay on this machine.

use super::{
    Outcome, Run, Verb,
    binding::{epic_host, with_forge},
    epic_check,
    evidence_gate::with_words,
    grand_findings, landed, lasting,
    lift_carry::{Bare, BareGit, is_detached_at},
    lifting::loop_dir,
    programs::programs,
    readers::Readers,
    recording::{RecordLock, StateLock},
    relocating, remainders,
    repair_children::{self, has_private, reviewed_in_private},
    review_cli::ReviewClone,
    write_atomic,
};
use crate::review_engine_commands::{
    driving::written,
    grand::{MAP, TO_JUDGE, as_read},
    keeping::REVIEWS,
    records::Records,
};
use clap::Args;
use larch_core::{
    implement_epic::{
        authority::check_every_writer,
        blocks::without_blocks,
        epic_snapshot::{
            Carried, Change, Child, Collected, Gathered, Grown, Handed, LaterEdit, LeftOut,
            Missing, Pinned, Role, Snapshot, Source, Told, carried_by, carried_from, criteria,
            found_wrong, is_elsewhere, is_group_epic, is_larchs, is_source, kept_private,
            later_edits,
            map::{Interface, Judged, Map, inventory},
            named_in, place, renamed, shown_before, tree_name, unknown_rest,
        },
        forge::{EpicView, ForgeKind, Issue, RunForge, for_review, left_out_line},
        going_on::Harm,
        landed::{Landed, LandedGit as _, Landing},
        lift_carry::CarryGit as _,
        repair_children::Searched,
        split::bare_title,
        table::{StateTable, Step, StepKind, StepState, project_of},
    },
    is_controlling_epic_title, read_optional_text,
    review_engine::{
        left::{Gap, Left},
        record::{self, Record},
        subject::{Commit, Digest, LIMIT, Obligation, Place, SEARCHES, Unit},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// `epic-snapshot`'s arguments.
#[derive(Args)]
pub struct EpicSnapshotArgs {
    #[arg(long)]
    pub(super) run: PathBuf,
    /// Which review of the epic it is for, from 1.
    #[arg(long)]
    cycle: u8,
    /// A `review-left` record of the last cycle, in place of what its records say.
    #[arg(long)]
    left: Option<PathBuf>,
    /// An issue that the epic or a child names and that is no source of its
    /// requirements, and why.
    #[arg(long, num_args = 2, value_names = ["ISSUE", "WHY"])]
    without: Vec<String>,
}

/// The files of a cycle's folder.
const SNAPSHOT: &str = "snapshot.json";
const SNAPSHOT_ID: &str = "snapshot.id";
/// The lines of the freeze.
const SAID: &str = "said.txt";
const TREES: &str = "trees";
/// Beside the cycles: what the landings brought so far.
const GROWN: &str = "grown.json";

/// Where the records of the epic's review are: in the place that outlasts the loop, or
/// with those of a loop that names none.
pub(super) fn folder(run: &Run) -> PathBuf {
    let shared = lasting::of(run).or_else(|| loop_dir(run));
    in_loop(&shared.unwrap_or_else(|| run.dir.clone()))
}

/// The folder of the review's records in `dir`.
pub(super) fn in_loop(dir: &Path) -> PathBuf {
    dir.join("epic-review")
}

/// Where the frozen trees for `dir`, a folder of the epic's review, are checked out. git
/// makes them again, and a reviewer works in them, so they stay in the loop's temporary
/// directory: Claude Code reads what the folders above its own hold for it, and those of
/// larch's state directory are the user's.
pub(super) fn trees(run: &Run, dir: &Path) -> PathBuf {
    let apart = lasting::of(run).and_then(|_| {
        let of = dir.strip_prefix(folder(run)).ok()?;
        Some(loop_dir(run)?.join("epic-trees").join(of))
    });
    apart.unwrap_or_else(|| dir.join(TREES))
}

/// Let `act` have the records of the epic's review, by the names of today.
///
/// # Errors
/// A record of moves that can't be read, and what `act` refuses.
pub(super) fn with_records<T>(
    run: &Run,
    act: impl FnOnce(&Records<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let (folder, moves) = (folder(run), relocating::moves(run)?);
    act(&Records {
        folder: &folder,
        root: &folder.join(REVIEWS),
        moves: &moves,
        epic: &run.epic(),
    })
}

pub(super) fn cycle_dir(run: &Run, cycle: u8) -> PathBuf {
    folder(run).join(format!("cycle-{cycle}"))
}

/// The changes of name of the epic's repositories.
type Moves = [(String, String)];

/// The record at `path` of `place`, as it was written: before one of `moves` it may
/// name the epic as it was then.
pub(super) fn kept<T: Record<Id = Place>>(
    path: &Path,
    place: &Place,
    moves: &Moves,
) -> Result<Option<T>, String> {
    let Some(record) = written::<T>(path)? else {
        return Ok(None);
    };
    let name = path.display();
    let found = renamed(&record.id(), moves)?;
    if found == *place {
        Ok(Some(record))
    } else {
        Err(format!("{name} is of {found}, not of {place}"))
    }
}

/// The snapshot recorded in `dir`, with its id. One whose id was not written
/// was never finished.
///
/// # Errors
/// One that is damaged, or not the one that its id names.
fn saved(dir: &Path, place: &Place, moves: &Moves) -> Result<Option<(Snapshot, Digest)>, String> {
    let path = dir.join(SNAPSHOT);
    let Some(id) = read_optional_text(&dir.join(SNAPSHOT_ID))? else {
        return Ok(None);
    };
    let Some(text) = read_optional_text(&path)? else {
        return Err(format!("{} is gone, and its id is there", path.display()));
    };
    let found = Digest::of(&text);
    if found.to_string() != id.trim() {
        let path = path.display();
        return Err(format!("{path} is not the snapshot {}", id.trim()));
    }
    Ok(kept(&path, place, moves)?.map(|snapshot| (snapshot, found)))
}

/// The snapshot of `cycle` with its id, `None` before one is whole.
///
/// # Errors
/// As [`saved`].
pub(super) fn of_cycle(run: &Run, cycle: u8) -> Result<Option<(Snapshot, Digest)>, String> {
    let at = place(&run.epic(), cycle);
    let found = saved(&cycle_dir(run, cycle), &at, &relocating::moves(run)?)?;
    Ok(found.filter(|(snapshot, _)| snapshot.is_complete()))
}

/// The issues that the reviewers of any cycle read, also those that were open to everyone
/// then. `None` before a snapshot is whole.
///
/// # Errors
/// As [`of_cycle`].
pub(super) fn read_by_reviewers(run: &Run) -> Result<Option<Vec<String>>, String> {
    let mut all: Option<BTreeSet<String>> = None;
    // An earlier larch searched in each.
    for cycle in 1..=LIMIT {
        if let Some((snapshot, _)) = of_cycle(run, cycle)? {
            let read = snapshot.gathered.sources.into_iter();
            (all.get_or_insert_default()).extend(read.map(|it| it.reference));
        }
    }
    Ok(all.map(|it| it.into_iter().collect()))
}

/// The PRs in the code that the cycles of `snapshots` searched.
pub(super) fn searched_prs<'a>(snapshots: impl IntoIterator<Item = &'a Snapshot>) -> Searched {
    let all = snapshots.into_iter().flat_map(|one| {
        let changes = one.gathered.changes.iter();
        changes.map(|it| (one.cycle(), it.pr.clone()))
    });
    all.collect()
}

/// The cycle whose snapshot the work of `cycle` reads. One after the last search
/// freezes none of its own. In the records of an earlier larch it can have one, which
/// counts once its map says that the search began.
pub(super) fn searched(run: &Run, cycle: u8) -> u8 {
    if cycle > SEARCHES && !cycle_dir(run, cycle).join(MAP).exists() {
        SEARCHES
    } else {
        cycle
    }
}

/// Whether the snapshot that the work of `cycle` reads is there, whole, with its trees.
///
/// # Errors
/// As [`of_cycle`].
pub(super) fn is_frozen(run: &Run, cycle: u8) -> Result<bool, String> {
    let cycle = searched(run, cycle);
    let trees = trees(run, &cycle_dir(run, cycle));
    let has = |it: &Pinned| is_detached_at(&trees.join(it.tree()), it.head.as_str());
    Ok(of_cycle(run, cycle)?.is_some_and(|(snapshot, _)| snapshot.revisions.iter().all(has)))
}

/// The whole snapshot of `cycle` with its map, the one that its reviewers read, both
/// as they were written.
///
/// # Errors
/// One that is missing, and a map of something else.
pub(super) fn mapped(run: &Run, cycle: u8, moves: &Moves) -> Result<(Snapshot, Map), String> {
    let (dir, at) = (cycle_dir(run, cycle), place(&run.epic(), cycle));
    let (snapshot, id) = saved(&dir, &at, moves)?
        .filter(|(snapshot, _)| snapshot.is_complete())
        .ok_or_else(|| format!("cycle {cycle} has no complete snapshot"))?;
    let map: Map =
        kept(&dir.join(MAP), &at, moves)?.ok_or_else(|| format!("cycle {cycle} has no map"))?;
    map.check(&snapshot, &id)?;
    as_read(&dir, &map)?;
    Ok((snapshot, map))
}

/// What the review of `step` left, for whoever reviews the epic. What a private finding's
/// repair left is private too, by its name, and so is what the PR doesn't show.
///
/// # Errors
/// A record that can't be read.
pub(super) async fn left_by(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
) -> Result<Vec<Carried>, String> {
    // Nobody reviews the others in rounds.
    if step.kind != StepKind::Issue {
        return Ok(Vec::new());
    }
    let left = remainders::read(forge, run, &step.name).await?;
    let mut all = match left {
        Some(left) => {
            let shown = carried_from(&left)?;
            let told = with_words(forge, run, step, left).await?;
            // Where the words are gone, the PR still shows that it lacks them.
            let is_lost = told.lacks_words();
            let mut all = carried_from(&told)?;
            // What the PR doesn't show goes by the name that it has there.
            for (one, there) in all.iter_mut().zip(&shown) {
                if is_lost || one != there {
                    one.id = kept_private(&there.id)?;
                }
            }
            all
        }
        None => vec![unknown_rest(&step.name)?],
    };
    let table = run.table()?;
    if reviewed_in_private(forge, run, (&table, step)).await? {
        for one in &mut all {
            one.id = kept_private(&one.id)?;
        }
    }
    Ok(all)
}

/// [`carried_by`] of `landing`, whose items are private where its step's review is. That is
/// known here once [`left_by`] asked for the step.
///
/// # Errors
/// As [`carried_by`] and [`has_private`].
pub(super) fn named_by(run: &Run, landing: &Landing) -> Result<Vec<Carried>, String> {
    let mut all = carried_by(landing, &run.table()?)?;
    if !all.is_empty() && has_private(run, &landing.step)? {
        for one in &mut all {
            one.id = kept_private(&one.id)?;
        }
    }
    Ok(all)
}

/// Record `snapshot`, and then its id: a stop between them leaves none.
fn save(dir: &Path, snapshot: &Snapshot) -> Result<Digest, String> {
    let text = record::write(snapshot)?;
    let id = Digest::of(&text);
    let path = dir.join(SNAPSHOT_ID);
    match fs::remove_file(&path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(format!("{}: {error}", path.display()));
        }
        _ => {}
    }
    write_atomic(&dir.join(SNAPSHOT), &text)?;
    write_atomic(&path, &format!("{id}\n"))?;
    Ok(id)
}

/// The name in the snapshot of the child that `step` builds.
pub(super) fn child_of(table: &StateTable, step: &str) -> String {
    let issue = table.get(step).and_then(|step| step.issue.clone());
    issue.unwrap_or_else(|| step.to_owned())
}

fn child(table: &StateTable, name: &str) -> Child {
    let of = |step: &&larch_core::implement_epic::table::Step| child_of(table, &step.name) == name;
    let steps = table.steps.iter().filter(of);
    Child {
        name: name.to_owned(),
        steps: steps.map(|step| step.name.clone()).collect(),
    }
}

/// The issue `reference`. On GitHub it may be an epic, with larch's blocks in it.
fn source(role: Role, reference: &str, issue: &Issue) -> Source {
    // The status that larch writes before it is no change of the text.
    let title = bare_title(&issue.title);
    let body = without_blocks(&issue.body);
    Source::new(role, reference, &issue.url, title, body)
}

/// The epic `reference`, without the blocks that larch keeps in it.
fn of_epic(role: Role, reference: &str, view: &EpicView) -> Source {
    let body = without_blocks(&view.body);
    Source::new(role, reference, &view.url, &view.title, body)
}

/// `source` with its comments as they are now, and a line for those that don't count
/// because their authors can't write there.
///
/// # Errors
/// They can't be read, or what an author may do there.
async fn commented(forge: &dyn RunForge, source: Source) -> Result<(Source, Vec<String>), String> {
    let comments = forge.comments(&source.reference).await;
    let comments = comments.map_err(|error| format!("its comments: {error}"))?;
    let (mut comments, internal) = for_review(comments);
    comments.retain(|it| !is_larchs(it));
    check_every_writer(forge, &source.reference, &mut comments).await?;
    let others = comments.iter().filter(|it| !it.trusted).count();
    let name = &source.reference;
    let mut lines = Vec::new();
    if others > 0 {
        lines.push(format!("outside {name}: {others} comment(s) of accounts that aren't known to write there don't count"));
    }
    lines.extend(left_out_line(name, internal));
    Ok((source.commented(comments), lines))
}

/// The group whose epics a text of `reference` names by their number alone, on
/// GitLab.
fn group_of<'a>(forge: &dyn RunForge, reference: &'a str) -> Option<&'a str> {
    if forge.kind() != ForgeKind::GitLab {
        return None;
    }
    let project = || project_of(reference)?.rsplit_once('/');
    reference
        .split_once('&')
        .or_else(project)
        .map(|(group, _)| group)
}

/// Add to the epic's growing record what a landing `brought`: its change, and the
/// text of its child and of the epic as they are now. Gives a line for each text
/// that can't be read: the freeze reads it anew.
///
/// # Errors
/// The record can't be read or written.
pub(super) async fn grow(
    forge: &dyn RunForge,
    run: &Run,
    mut brought: Gathered,
) -> Result<Vec<String>, String> {
    let epic = run.epic();
    let table = run.table()?;
    let mut lines = Vec::new();
    let names: BTreeSet<String> = brought.changes.iter().map(|it| it.child.clone()).collect();
    let mut unread = |what: &str, why: String| {
        lines.push(format!("grown unrecorded: {what} can't be read: {why}"));
    };
    for name in names {
        if project_of(&name).is_some() {
            let read = match forge.read_issue(&name).await {
                Ok(issue) => commented(forge, source(Role::Child, &name, &issue)).await,
                Err(error) => Err(error.to_string()),
            };
            match read {
                Ok((source, _)) => brought.sources.push(source),
                Err(why) => unread(&name, why),
            }
        }
        brought.children.push(child(&table, &name));
    }
    let read = match forge.read_epic(&epic).await {
        Ok(view) => commented(forge, of_epic(Role::Epic, &epic, &view)).await,
        Err(error) => Err(error.to_string()),
    };
    match read {
        Ok((source, _)) => brought.sources.push(source),
        Err(why) => unread(&epic, why),
    }

    let _lock = StateLock::take(run, "grown")?;
    let path = folder(run).join(GROWN);
    let place = place(&epic, 1);
    let moves = relocating::moves(run)?;
    let mut grown = match kept::<Grown>(&path, &place, &moves)? {
        Some(grown) => renamed(&grown, &moves)?,
        None => Grown {
            place,
            gathered: Gathered::default(),
        },
    };
    grown.gathered.take(brought);
    write_atomic(&path, &record::write(&grown)?)?;
    Ok(lines)
}

/// `epic-snapshot`: freeze what the cycle reads, or make the trees of the
/// complete snapshot that is there again.
///
/// # Errors
/// Refuses protocol 2, a cycle whose earlier ones have no complete snapshot and
/// map, a damaged record, and a file error. What can't be read of the epic is
/// said in the snapshot, which is incomplete then.
pub(super) fn snapshot_verb(args: &EpicSnapshotArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let landed = landed::of_run(&run)?
        .ok_or("an epic of protocol 2 has no snapshot: it keeps no record of what it landed")?;
    let epic = run.epic();
    let at = place(&epic, args.cycle);
    at.check()?;
    let dir = cycle_dir(&run, args.cycle);
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let trees = trees(&run, &dir);
    let _lock = RecordLock::take(dir.join("lock"), "snapshot", &args.cycle.to_string())?;
    let moves = relocating::moves(&run)?;
    let mut earlier = Vec::new();
    let mut interfaces: BTreeMap<String, Interface> = BTreeMap::new();
    let mut last = None;
    for cycle in 1..args.cycle {
        let (snapshot, map) = mapped(&run, cycle, &moves)?;
        let blocked = map.ledger.summary().blocked;
        if blocked != 0 {
            return Err(format!(
                "the map of cycle {cycle} is damaged: {blocked} obligation(s) are blocked, and no such map is taken"
            ));
        }
        for one in map.interfaces.all() {
            interfaces.insert(one.name.clone(), renamed(one, &moves)?);
        }
        earlier.push(renamed(&snapshot, &moves)?);
        last = Some((snapshot, map));
    }
    let known = saved(&dir, &at, &moves)?;
    if let Some((snapshot, id)) = &known
        && snapshot.is_complete()
    {
        if !(args.left.is_none() && args.without.is_empty()) {
            return Err(format!(
                "the snapshot {id} is complete, and is not made again from other files"
            ));
        }
        let clones = with_forge(&epic, async |forge, _| {
            let projects = snapshot.revisions.iter().map(|it| it.project.as_str());
            Ok(clones(forge, projects, &moves).await)
        })?;
        let missing = landed::in_git(|| again((&dir, &trees), snapshot, &clones))?;
        if !dir.join(TO_JUDGE).exists() {
            ask(&dir, snapshot, id)?;
        }
        // The freeze may have been stopped before it could say them.
        let said = read_optional_text(&dir.join(SAID))?;
        let said = said.unwrap_or_else(|| format!("what the freeze said is lost: no {SAID}"));
        let lines = said.lines().map(str::to_owned).collect();
        return Ok(Outcome::ok(answer(&dir, lines, &missing, id)));
    }
    let mut left = last_left(&run, args, &moves)?;
    if let Some((snapshot, map)) = &last {
        for item in &mut left {
            item.bind(snapshot, map);
            item.demands = renamed(&item.demands, &moves)?;
        }
    }
    let records = Records {
        folder: &folder(&run),
        root: &folder(&run).join(REVIEWS),
        moves: &moves,
        epic: &epic,
    };
    let checked = records.verified(args.cycle.saturating_sub(1))?;
    // An item that nobody could examine goes on as it was, with its facts.
    for item in &mut left {
        if let Handed::Gap(Gap {
            what: Some(Obligation::Carried(id)),
            ..
        }) = &item.what
            && let Some(known) = earlier
                .last()
                .and_then(|it| it.gathered.carried.iter().find(|it| it.id == *id))
        {
            *item = known.clone();
        }
    }
    // The commits that were read stay those of the cycle.
    let known = known.map(|(snapshot, _)| renamed(&snapshot.revisions, &moves));
    let freeze = Freeze {
        run: &run,
        table: run.table()?,
        at,
        dir: &dir,
        trees: &trees,
        earlier: &earlier,
        interfaces,
        pinned: known.transpose()?,
        moves: &moves,
        left,
        harms: checked.map_or_else(Vec::new, |it| it.left),
        without: without(args)?,
    };
    let read = with_forge(&epic, async |forge, _| freeze.read(forge, &landed).await)?;
    let (snapshot, mut lines, missing) = landed::in_git(|| freeze.complete(read))?;
    for one in &snapshot.left_out {
        lines.push(format!("left-out {}: {}", one.reference, one.why));
    }
    // These first: with its id, a snapshot is finished.
    write_atomic(&dir.join(SAID), &(lines.join("\n") + "\n"))?;
    ask(&dir, &snapshot, &Digest::of(&record::write(&snapshot)?))?;
    let id = save(&dir, &snapshot)?;
    Ok(Outcome::ok(answer(&dir, lines, &missing, &id)))
}

/// Write what is to be judged of `snapshot`, whose id is `id`.
fn ask(dir: &Path, snapshot: &Snapshot, id: &Digest) -> Result<(), String> {
    let open = serde_json::to_string_pretty(&Judged::open(snapshot, id));
    let open = open.map_err(|error| error.to_string())?;
    write_atomic(&dir.join(TO_JUDGE), &(open + "\n"))
}

/// The lines of an answer. Its last one says whether the snapshot is whole.
fn answer(dir: &Path, mut lines: Vec<String>, missing: &[Missing], id: &Digest) -> Vec<String> {
    let one = |it: &Missing| format!("missing {}: {}", it.what, it.why.replace('\n', " "));
    lines.extend(missing.iter().map(one));
    lines.push(format!("folder {}", dir.display()));
    lines.push(format!("snapshot {id} {}", whole(missing.is_empty())));
    lines
}

const fn whole(complete: bool) -> &'static str {
    if complete { "complete" } else { "incomplete" }
}

/// The issues that `--without` leaves out, each with its reason.
fn without(args: &EpicSnapshotArgs) -> Result<Vec<LeftOut>, String> {
    let one = |pair: &[String]| match pair {
        [name, why] if is_source(name) && !why.trim().is_empty() => Ok(LeftOut {
            reference: name.clone(),
            why: why.clone(),
        }),
        _ => Err(format!("--without {pair:?} is no issue and reason")),
    };
    args.without.chunks(2).map(one).collect()
}

/// What the cycle before hands on: from the record that was given, else from all
/// that is on record of it.
///
/// # Errors
/// A record that is damaged or another's.
fn last_left(run: &Run, args: &EpicSnapshotArgs, moves: &Moves) -> Result<Vec<Carried>, String> {
    let Some(path) = &args.left else {
        if args.cycle == 1 {
            return Ok(Vec::new());
        }
        return carried_from(&epic_check::handed_on(run, args.cycle - 1)?);
    };
    let name = path.display().to_string();
    let text = read_optional_text(path)?.ok_or_else(|| format!("{name} is not there"))?;
    let left: Left = record::take(&name, &text).map_err(|why| why.to_string())?;
    let last = matches!(left.place.unit, Unit::Epic { cycle } if cycle + 1 == args.cycle);
    if !last || renamed(&left.place.subject, moves)? != run.epic() {
        let place = &left.place;
        return Err(format!("{name}: {place} hands nothing on to this cycle"));
    }
    carried_from(&left)
}

/// Where to clone each project from, with its present name, or why nobody knows.
pub(super) type Clones = BTreeMap<String, Result<(String, String), String>>;

pub(super) async fn clones<'a>(
    forge: &dyn RunForge,
    projects: impl Iterator<Item = &'a str>,
    moves: &Moves,
) -> Clones {
    let mut all = Clones::new();
    for project in projects {
        if !all.contains_key(project) {
            let now = moves.iter().fold(
                project,
                |name, (from, to)| {
                    if name == from { to } else { name }
                },
            );
            let settings = forge.settings(now).await;
            let url = settings.map(|it| (it.clone_url, now.to_owned()));
            let url = url.map_err(|it| it.to_string());
            all.insert(project.to_owned(), url);
        }
    }
    all
}

/// The frozen tree of `pinned` beneath `dir`, there already or made.
pub(super) fn tree(trees: &Path, pinned: &Pinned, clones: &Clones) -> Result<Bare, String> {
    let (url, project) = match clones.get(&pinned.project) {
        Some(Ok((url, now))) => (Ok(url.as_str()), now.as_str()),
        Some(Err(why)) => (Err(why.as_str()), pinned.project.as_str()),
        None => (Err("its settings were not read"), pinned.project.as_str()),
    };
    let to = trees.join(pinned.tree());
    // One that broke off on its branch is made again: see `is_frozen`.
    if to.exists() && !is_detached_at(&to, pinned.head.as_str()) {
        fs::remove_dir_all(&to).map_err(|error| format!("{}: {error}", to.display()))?;
    }
    Bare::checked_out((url, project), &to, pinned.head.as_str())
}

fn missing(what: impl Into<String>, why: impl Into<String>) -> Missing {
    Missing {
        what: what.into(),
        why: why.into(),
    }
}

/// The frozen trees that could be made, by their names.
type Trees = BTreeMap<String, Bare>;

/// How a target branch is named where it is missing.
fn target_name(pinned: &Pinned) -> String {
    format!("{} {}", pinned.project, pinned.branch)
}

/// Make the trees and the reading files of `snapshot` again, and name what of its
/// evidence is gone.
fn again(
    (dir, trees): (&Path, &Path),
    snapshot: &Snapshot,
    clones: &Clones,
) -> Result<Vec<Missing>, String> {
    let mut gone = Vec::new();
    for pinned in &snapshot.revisions {
        let bare = match tree(trees, pinned, clones) {
            Ok(bare) => bare,
            Err(why) => {
                gone.push(missing(target_name(pinned), why));
                continue;
            }
        };
        let git = BareGit::open(&bare)?;
        let name = pinned.tree();
        let changes = snapshot.gathered.changes.iter();
        for change in changes.filter(|it| it.tree == name && !it.paths.is_empty()) {
            if let Err(why) = change.again(&git, pinned.head.as_str()) {
                gone.push(missing(&change.pr, why));
            }
        }
        gone.extend(patches((dir, trees), snapshot, (pinned, &git), true)?);
    }
    texts(dir, snapshot)?;
    Ok(gone)
}

/// Write the patch of each change, and of each later commit, of the tree of
/// `pinned`; with `keep` only those that are not there. Gives those that git can't
/// show.
fn patches(
    (dir, trees): (&Path, &Path),
    snapshot: &Snapshot,
    (pinned, git): (&Pinned, &BareGit<'_>),
    keep: bool,
) -> Result<Vec<Missing>, String> {
    let name = pinned.tree();
    let runner = programs();
    let clone = ReviewClone::new(&trees.join(&name), &runner);
    let runtime = larch_adapters::runtime::LarchRuntime::new().map_err(|it| it.to_string())?;
    let mut gone = Vec::new();
    let mut write = |file: String, what: &str, from: &str, to: &str| {
        let path = dir.join("changes").join(file);
        if keep && path.exists() {
            return Ok(());
        }
        match runtime.block_on(clone.diff(from, to, &[], false)) {
            Ok(diff) => write_atomic(&path, &String::from_utf8_lossy(&diff)),
            Err(why) => {
                gone.push(missing(what, why));
                Ok(())
            }
        }
    };
    let changes = snapshot.gathered.changes.iter();
    for change in changes.filter(|it| it.tree == name) {
        if let Some((before, last)) = change.patched() {
            write(change.patch(), &change.pr, before.as_str(), last.as_str())?;
        }
    }
    for edit in snapshot.later.iter().filter(|it| it.tree == name) {
        let commit = edit.commit.as_str();
        // Of a commit that can't be read the diff says so.
        let parents = git.parents(commit).unwrap_or_default();
        let first = parents.into_iter().next();
        let parent = first.unwrap_or_else(|| format!("{commit}^"));
        write(edit.patch(), commit, &parent, commit)?;
    }
    Ok(gone)
}

/// Write the sources and their inventories as a reader wants them.
fn texts(dir: &Path, snapshot: &Snapshot) -> Result<(), String> {
    for source in &snapshot.gathered.sources {
        let (url, title) = (&source.url, &source.title);
        let text = format!("{url}\n\n# {title}\n\n{}\n{}", source.body, source.said());
        write_atomic(&dir.join("sources").join(source.file()), &text)?;
    }
    let inventory = inventory(snapshot, "");
    let mut items = String::new();
    for item in inventory.items() {
        let _ = writeln!(items, "{}\t{}", item.id, item.text);
    }
    write_atomic(&dir.join("items.tsv"), &items)
}

/// The messages of the commits that `landing` brought, as the tree `bare` has them.
pub(super) fn messages(landing: &Landing, bare: Option<&Bare>) -> String {
    let all = match (&landing.within, landing.range(), bare) {
        (Some(outer), ..) => return format!("\n\n# Its commits came with {outer}\n"),
        (None, Some((before, last)), Some(bare)) => {
            BareGit::open(bare).and_then(|git| git.messages(before, last))
        }
        _ => Err("nobody knows them".to_owned()),
    };
    match all {
        Ok(all) => {
            let mut told = String::new();
            for (id, text) in all {
                let _ = write!(told, "\n\n# Commit {id}\n\n{text}\n");
            }
            told
        }
        Err(why) => format!("\n\n# Its commits can't be read: {why}\n"),
    }
}

/// Add to `carried` what the last cycle `left`. An item of it can be there already:
/// once the commits of its landing are known, its review is read anew.
pub(super) fn and_left(carried: &mut Vec<Carried>, left: &[Carried]) {
    for one in left {
        if !carried.iter().any(|it| it.id == one.id) {
            carried.push(one.clone());
        }
    }
}

/// One freeze of a cycle.
struct Freeze<'a> {
    run: &'a Run,
    table: StateTable,
    at: Place,
    dir: &'a Path,
    trees: &'a Path,
    earlier: &'a [Snapshot],
    /// By name, those of the earlier cycles' maps.
    interfaces: BTreeMap<String, Interface>,
    /// The commits of an incomplete snapshot of the cycle.
    pinned: Option<Vec<Pinned>>,
    moves: &'a Moves,
    /// What the last cycle hands on.
    left: Vec<Carried>,
    /// What the check of the last cycle's repairs found wrong in what their reviews
    /// left.
    harms: Vec<Harm>,
    without: Vec<LeftOut>,
}

/// What the forge gave of an epic.
struct Read {
    look: landed::Look,
    revisions: Vec<Pinned>,
    clones: Clones,
    sources: Vec<Source>,
    /// How many of the epic's children there are.
    listed: usize,
    /// How many others are named and were asked for.
    named: usize,
    left_out: Vec<LeftOut>,
    missing: Vec<Missing>,
    /// As [`Snapshot::closed`].
    closed: Vec<String>,
    /// What the reviews of the children hand on.
    carried: Vec<Carried>,
    /// `github` or `gitlab`.
    forge: &'static str,
    host: String,
    lines: Vec<String>,
}

/// The commits of others on what the epic landed. The changes in `all` take their landing order.
fn later(read: &mut Read, trees: &Trees, all: &mut Gathered) -> Result<Vec<LaterEdit>, String> {
    let mut later = Vec::new();
    for pinned in &read.revisions {
        let name = pinned.tree();
        let Some(bare) = trees.get(&name) else {
            continue;
        };
        let git = BareGit::open(bare)?;
        match git.line(pinned.start.as_str(), pinned.head.as_str()) {
            Ok(line) => all.order(&name, &line),
            Err(why) => read.missing.push(missing(target_name(pinned), why)),
        }
        match later_edits(&git, &read.look.landed, pinned, &all.changes) {
            Ok(edits) => later.extend(edits),
            Err(why) => read.missing.push(missing(target_name(pinned), why)),
        }
    }
    Ok(later)
}

/// Why an issue is left out that nobody decided about. The next cycle looks again.
const OUTSIDE: &str =
    "it is outside the epic's projects, and the forge doesn't say that everyone can read it";

/// Whether `name`, an issue or a group's epic, is of the epic `subject` or of one of the
/// `projects`. A group's epics are for who reads the group, and its projects lie within.
fn is_within(name: &str, subject: &str, projects: &BTreeSet<String>) -> bool {
    let Some((group, _)) = name.split_once('&') else {
        return project_of(name)
            .is_some_and(|name| projects.iter().any(|it| it.eq_ignore_ascii_case(name)));
    };
    let own = subject.split_once('&').map(|(own, _)| own);
    let mut folders = projects.iter().filter_map(|it| {
        let rest = it.get(group.len()..)?;
        rest.starts_with('/').then(|| &it[..group.len()])
    });
    own.is_some_and(|it| it.eq_ignore_ascii_case(group))
        || folders.any(|it| it.eq_ignore_ascii_case(group))
}

impl Freeze<'_> {
    /// Whether an earlier cycle read `source`, as what it is now, with the text that it has
    /// now.
    fn was_read(&self, source: &Source) -> bool {
        let is_child = |it: &Source| matches!(it.role, Role::Child | Role::Earlier);
        let mut all = self
            .earlier
            .iter()
            .rev()
            .flat_map(|it| &it.gathered.sources);
        // The newest look counts.
        all.find(|it| it.reference == source.reference && is_child(it) == is_child(source))
            .is_some_and(|it| it.digest == source.digest)
    }

    /// Read the forge: the issues, how each PR stands, and the target branches.
    async fn read(&self, forge: &dyn RunForge, before: &Landed) -> Result<Read, String> {
        let look = landed::look(forge, self.run, &self.table, before).await?;
        let mut read = Read {
            missing: look
                .failed
                .iter()
                .map(|(pr, why)| missing(pr, why))
                .collect(),
            lines: look.changed.clone(),
            look,
            revisions: Vec::new(),
            clones: Clones::new(),
            sources: Vec::new(),
            listed: 0,
            named: 0,
            left_out: Vec::new(),
            closed: Vec::new(),
            carried: Vec::new(),
            forge: forge.kind().as_str(),
            host: epic_host(&self.at.subject)?,
        };
        self.requirements(forge, &mut read).await;
        self.comments(forge, &mut read, 0).await;
        let own = read.sources.len();
        let mut readers = Readers::new(forge, &self.at.subject);
        self.references(forge, &mut read, &mut readers).await;
        self.comments(forge, &mut read, own).await;
        self.targets(forge, &mut read).await?;
        let landed: BTreeSet<&str> = read.revisions.iter().map(|it| &*it.project).collect();
        for source in &read.sources {
            for project in &landed {
                if !readers.reads_from(project, &source.reference).await {
                    read.closed.push(source.reference.clone());
                    break;
                }
            }
        }
        self.remainders(forge, &mut read).await?;
        self.lost_reviews(forge, &mut read).await?;
        let projects = read.revisions.iter().map(|it| it.project.as_str());
        read.clones = clones(forge, projects, self.moves).await;
        Ok(read)
    }

    /// The epic, and its children: those the forge lists, and the issues of its
    /// steps.
    async fn requirements(&self, forge: &dyn RunForge, read: &mut Read) {
        let epic = &self.at.subject;
        match forge.read_epic(epic).await {
            Ok(view) => read.sources.push(of_epic(Role::Epic, epic, &view)),
            Err(error) => read.missing.push(missing(epic, error.to_string())),
        }
        let mut children = Vec::new();
        match forge.every_child(epic).await {
            Ok((issues, nested)) => {
                read.listed = issues.len() + nested.len();
                for issue in issues {
                    children.push(source(Role::Child, &issue.reference, &issue));
                }
                for name in nested {
                    match forge.read_epic(&name).await {
                        Ok(view) => children.push(of_epic(Role::Child, &name, &view)),
                        Err(error) => read.missing.push(missing(name, error.to_string())),
                    }
                }
            }
            Err(error) => {
                let what = format!("the children of {epic}");
                read.missing.push(missing(what, error.to_string()));
            }
        }
        let mut asked: BTreeSet<&str> = BTreeSet::new();
        for step in &self.table.steps {
            let Some(issue) = step.issue.as_deref() else {
                continue;
            };
            let known = children.iter().any(|it| it.reference == issue);
            if known || issue == epic || !asked.insert(issue) {
                continue;
            }
            read.listed += 1;
            match forge.read_issue(issue).await {
                Ok(found) => children.push(source(Role::Child, issue, &found)),
                Err(error) => read.missing.push(missing(issue, error.to_string())),
            }
        }
        children.sort_by(|one, other| one.reference.cmp(&other.reference));
        read.sources.extend(children);
    }

    /// The comments of each source after the first `known` ones. With them a text is whole,
    /// and shows whether an earlier cycle read it.
    async fn comments(&self, forge: &dyn RunForge, read: &mut Read, known: usize) {
        for source in read.sources.iter_mut().skip(known) {
            match commented(forge, source.clone()).await {
                Ok((whole, lines)) => {
                    *source = whole;
                    read.lines.extend(lines);
                }
                Err(why) => read.missing.push(missing(&source.reference, why)),
            }
            match source.role {
                Role::Child if self.was_read(source) => source.role = Role::Earlier,
                Role::Control | Role::Reference => source.is_settled = self.was_read(source),
                _ => {}
            }
        }
    }

    /// The other issues that the epic and its children name. One outside the epic's
    /// projects is read only where everyone can read it.
    async fn references(&self, forge: &dyn RunForge, read: &mut Read, readers: &mut Readers<'_>) {
        let issues = self.table.steps.iter().filter_map(|it| it.issue.as_ref());
        let all = std::iter::once(&self.at.subject).chain(issues);
        let known: BTreeSet<&str> = all.filter_map(|it| project_of(it)).collect();
        let mut names: Vec<String> = Vec::new();
        for source in &read.sources {
            let own = project_of(&source.reference).into_iter();
            let projects: Vec<&str> = own.chain(known.iter().copied()).collect();
            let text = format!("{}\n\n{}", source.title, source.body);
            let comments = source.comments.iter().map(|it| it.body.as_str());
            let group = group_of(forge, &source.reference);
            // Each is a text by itself: a fence that one leaves open hides nothing of the next.
            let all = std::iter::once(text.as_str()).chain(comments);
            for name in all.flat_map(|it| named_in(it, &projects, group, &read.host)) {
                let there = read.sources.iter().map(|it| &it.reference).chain(&names);
                let mut there = there.chain(read.missing.iter().map(|it| &it.what));
                if !there.any(|it| it.eq_ignore_ascii_case(&name)) {
                    names.push(name);
                }
            }
        }
        for one in &self.without {
            if !names
                .iter()
                .any(|it| it.eq_ignore_ascii_case(&one.reference))
            {
                read.lines
                    .push(format!("unused --without {}", one.reference));
            }
        }
        let landed = &read.look.landed;
        let prs = self.table.steps.iter().flat_map(|it| &it.mr);
        let prs = prs.chain(landed.landings.iter().map(|it| &it.pr));
        let own_projects: BTreeSet<String> = (prs.filter_map(|it| project_of(it)))
            .chain(known.iter().copied())
            .chain(landed.targets.iter().map(|it| &*it.project))
            .map(str::to_owned)
            .collect();
        for name in names {
            // What somebody left out in an earlier cycle stays out.
            let before = self.earlier.iter().flat_map(|it| &it.left_out);
            let before = before.filter(|it| it.why != OUTSIDE);
            let mut without = self.without.iter().chain(before);
            if let Some(one) = without.find(|it| it.reference.eq_ignore_ascii_case(&name)) {
                read.left_out.push(one.clone());
                continue;
            }
            let is_pr = |reference| LeftOut {
                reference,
                why: "it is a PR".to_owned(),
            };
            // GitHub numbers issues and PRs together.
            if read.look.landed.get(&name).is_some() {
                read.left_out.push(is_pr(name));
                continue;
            }
            if is_elsewhere(&name) {
                read.named += 1;
                let why = "it is on another forge than the epic";
                read.missing.push(missing(name, why));
                continue;
            }
            if !is_within(&name, &self.at.subject, &own_projects)
                && !readers.read_named(&name).await
            {
                read.left_out.push(LeftOut {
                    reference: name,
                    why: OUTSIDE.to_owned(),
                });
                continue;
            }
            if is_group_epic(&name) {
                read.named += 1;
                match forge.read_epic(&name).await {
                    Ok(view) => read.sources.push(of_epic(Role::Control, &name, &view)),
                    Err(error) => read.missing.push(missing(name, error.to_string())),
                }
                continue;
            }
            match forge.read_issue(&name).await {
                Ok(issue)
                    if ["/pull/", "/merge_requests/"]
                        .iter()
                        .any(|it| issue.url.contains(it)) =>
                {
                    read.left_out.push(is_pr(name));
                }
                Ok(issue) => {
                    let role = if is_controlling_epic_title(&issue.title) {
                        Role::Control
                    } else {
                        Role::Reference
                    };
                    read.named += 1;
                    read.sources.push(source(role, &name, &issue));
                }
                Err(error) => {
                    read.named += 1;
                    read.missing.push(missing(name, error.to_string()));
                }
            }
        }
    }

    /// What the review of each step that landed since left, from the file that its
    /// row names.
    async fn remainders(&self, forge: &dyn RunForge, read: &mut Read) -> Result<(), String> {
        let new = read.look.landed.landings.iter();
        let new: BTreeSet<&str> = new
            .filter(|it| self.is_new(it))
            .map(|it| it.step.as_str())
            .collect();
        for step in new {
            let Some(row) = self.table.get(step) else {
                continue;
            };
            match left_by(forge, self.run, row).await {
                Ok(left) => read.carried.extend(left),
                Err(why) => {
                    let what = format!("what the review of {step} left");
                    read.missing.push(missing(what, why));
                }
            }
        }
        Ok(())
    }

    /// What the epic and its projects show of reviews whose records are lost.
    async fn lost_reviews(&self, forge: &dyn RunForge, read: &mut Read) -> Result<(), String> {
        if !matches!(self.at.unit, Unit::Epic { cycle: 1 }) {
            return Ok(());
        }
        let moved = repair_children::moved_out_before(self.run)?;
        match grand_findings::before(forge, self.run).await {
            Ok(shown) => {
                let shown = shown_before(&shown, &self.table, &moved)?;
                read.carried.extend(shown);
            }
            Err(why) => (read.missing).push(missing("what the lost review posted", why)),
        }
        Ok(())
    }

    /// The commit of each target branch: the one the cycle has already, else
    /// the one its landings were just read at, else where the forge shows it.
    async fn targets(&self, forge: &dyn RunForge, read: &mut Read) -> Result<(), String> {
        for target in &read.look.landed.targets {
            let (project, branch) = (target.project.as_str(), target.branch.as_str());
            let is = |it: &&Pinned| (it.project.as_str(), it.branch.as_str()) == (project, branch);
            let pinned = self.pinned.iter().flatten().find(is);
            if let Some(pinned) = pinned {
                read.revisions.push(pinned.clone());
                continue;
            }
            let landings = &read.look.landed.landings;
            let failed = |pr: &String| read.look.failed.iter().any(|(it, _)| it == pr);
            let looked = landings.iter().any(|it| {
                it.range().is_some()
                    && it.within.is_none()
                    && (it.project(), it.branch.as_str()) == (project, branch)
                    && !failed(&it.pr)
            });
            let head = if looked {
                target.seen.clone()
            } else {
                let what = format!("{project} {branch}");
                match forge.branch(project, branch).await {
                    Ok(Some(found)) => found.head,
                    Ok(None) => {
                        read.missing.push(missing(what, "the branch is gone"));
                        continue;
                    }
                    Err(error) => {
                        read.missing.push(missing(what, error.to_string()));
                        continue;
                    }
                }
            };
            read.revisions.push(Pinned {
                project: project.to_owned(),
                branch: branch.to_owned(),
                start: Commit::new(&target.start)?,
                head: Commit::new(&head)?,
            });
        }
        Ok(())
    }

    /// Whether a landing is one that no earlier cycle read.
    fn is_new(&self, landing: &Landing) -> bool {
        let mut read = self.earlier.iter().flat_map(|it| &it.gathered.changes);
        // One that was unknown then can be known now.
        !read.any(|it| it.pr == landing.pr && (it.last.is_some() || landing.range().is_none()))
    }

    /// Check the trees out, read the changes in them and make the snapshot of all
    /// that was `read`. Gives also the lines on what differs from the landings'
    /// records, and what is missing.
    fn complete(&self, mut read: Read) -> Result<(Snapshot, Vec<String>, Vec<Missing>), String> {
        let mut trees = Trees::new();
        for pinned in &read.revisions {
            match tree(self.trees, pinned, &read.clones) {
                Ok(bare) => drop(trees.insert(pinned.tree(), bare)),
                Err(why) => read.missing.push(missing(target_name(pinned), why)),
            }
        }
        let mut all = Gathered {
            sources: std::mem::take(&mut read.sources),
            ..Gathered::default()
        };
        let told = self.changes(&mut read, &trees, &mut all)?;
        let landed = |step: &Option<String>| {
            let mut changes = all.changes.iter();
            changes.any(|it| Some(&it.step) == step.as_ref())
        };
        let rest = std::mem::take(&mut read.carried).into_iter();
        // What a lost review left is of no step.
        let (leaves, rest): (Vec<_>, Vec<_>) = rest
            .filter(|it| it.step.is_none() || landed(&it.step))
            .partition(Carried::is_leave);
        let before = self.earlier.iter().flat_map(|it| &it.gathered.leaves);
        all.leaves.extend(before.cloned());
        and_left(&mut all.leaves, &leaves);
        all.carried.extend(rest);
        and_left(&mut all.carried, &self.left);
        let cycle = match self.at.unit {
            Unit::Epic { cycle } => cycle,
            _ => 1,
        };
        found_wrong(&mut all.carried, &self.harms, cycle.saturating_sub(1))?;
        // What nobody checked is looked at first.
        (all.carried).sort_by_key(|it| !matches!(it.what, Handed::Repair(_)));
        self.children(&mut all);
        let mut earlier: Vec<Child> = Vec::new();
        for name in self.earlier.iter().flat_map(Snapshot::children) {
            let mut known = all.children.iter().chain(&earlier);
            if !known.any(|it| it.name == name.name) {
                earlier.push(child(&self.table, &name.name));
            }
        }
        let later = later(&mut read, &trees, &mut all)?;
        let mut snapshot = Snapshot {
            place: self.at.clone(),
            forge: read.forge.to_owned(),
            host: read.host,
            criteria: criteria(&all.sources),
            revisions: read.revisions,
            gathered: all,
            earlier,
            collected: Collected {
                children: read.listed,
                named: read.named,
            },
            left_out: read.left_out,
            closed: read.closed,
            later,
            told,
            touches: Vec::new(),
            missing: Vec::new(),
        };
        let changed = snapshot.paths();
        let touches = self.interfaces.values();
        let touches = touches.filter(|it| it.is_touched(&changed));
        let touches = touches.map(|it| Interface {
            // The words of the earlier cycles' PRs.
            said: Vec::new(),
            ..it.clone()
        });
        snapshot.touches = touches.collect();
        let mut gone = read.missing;
        for pinned in &snapshot.revisions {
            if let Some(bare) = trees.get(&pinned.tree()) {
                let git = BareGit::open(bare)?;
                gone.extend(patches(
                    (self.dir, self.trees),
                    &snapshot,
                    (pinned, &git),
                    false,
                )?);
            }
        }
        texts(self.dir, &snapshot)?;
        snapshot.missing.clone_from(&gone);
        let path = folder(self.run).join(GROWN);
        let grown: Option<Grown> = kept(&path, &place(&self.at.subject, 1), self.moves)?;
        let grown = grown.map_or_else(Gathered::default, |it| it.gathered);
        let grown = renamed(&grown, self.moves)?;
        let mut lines = read.lines;
        for line in snapshot.gathered.differences(&grown, self.earlier) {
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
        Ok((snapshot, lines, gone))
    }

    /// Add to `all` each landing as the `trees` show it, also one that an earlier cycle
    /// read: each cycle searches the whole epic. What its review left is carried once.
    /// Gives what every landed PR says of itself.
    fn changes(
        &self,
        read: &mut Read,
        trees: &Trees,
        all: &mut Gathered,
    ) -> Result<Vec<Told>, String> {
        let landed = &read.look.landed;
        let late = self.late(landed, &read.revisions, trees)?;
        let mut said = Vec::new();
        for landing in &landed.landings {
            let is_new = self.is_new(landing);
            if late.contains(&landing.pr) {
                if is_new {
                    let line = format!("later {}: it landed after the freeze", landing.pr);
                    read.lines.push(line);
                }
                continue;
            }
            let tree = tree_name(landing.project(), &landing.branch);
            said.push(Told {
                pr: landing.pr.clone(),
                description: read
                    .look
                    .texts
                    .get(&landing.pr)
                    .cloned()
                    .unwrap_or_default(),
                messages: messages(landing, trees.get(&tree)),
            });
            let child = child_of(&self.table, &landing.step);
            let text = read.look.texts.get(&landing.pr).map_or("", String::as_str);
            let on = (landing.project(), landing.branch.as_str());
            let mut pinned = read.revisions.iter();
            let pinned = pinned.find(|it| (it.project.as_str(), it.branch.as_str()) == on);
            let of = (landed, landing);
            let change = match pinned.and_then(|it| Some((it, trees.get(&it.tree())?))) {
                Some((pinned, bare)) => {
                    let git = BareGit::open(bare)?;
                    Change::of(&git, of, &child, text, pinned.head.as_str())
                }
                None => Change::with(of, &child, text, &[]),
            };
            let mut change = change.or_else(|why| {
                if !read.missing.iter().any(|it| it.what == landing.pr) {
                    read.missing.push(missing(&landing.pr, why));
                }
                Change::with(of, &child, text, &[])
            })?;
            let carried = if is_new {
                named_by(self.run, landing)?
            } else {
                // The earlier map has an answer to each of these words.
                change.said.clear();
                Vec::new()
            };
            all.take(Gathered {
                changes: vec![change],
                carried,
                ..Gathered::default()
            });
        }
        Ok(said)
    }

    /// The PRs that landed after the commits that the cycle has already.
    fn late(
        &self,
        landed: &Landed,
        revisions: &[Pinned],
        trees: &Trees,
    ) -> Result<BTreeSet<String>, String> {
        let mut late = BTreeSet::new();
        if self.pinned.is_none() {
            return Ok(late);
        }
        for pinned in revisions {
            let Some(bare) = trees.get(&pinned.tree()) else {
                continue;
            };
            let git = BareGit::open(bare)?;
            for landing in &landed.landings {
                let on = (landing.project(), landing.branch.as_str());
                if on == (pinned.project.as_str(), pinned.branch.as_str())
                    && let Some((_, last)) = landing.range()
                    // A commit that isn't in the clone isn't in the branch.
                    && !git.is_ancestor(last, pinned.head.as_str()).unwrap_or(false)
                {
                    late.insert(landing.pr.clone());
                }
            }
        }
        for landing in &landed.landings {
            if landing
                .within
                .as_ref()
                .is_some_and(|outer| late.contains(outer))
            {
                late.insert(landing.pr.clone());
            }
        }
        Ok(late)
    }

    /// Name the children that the cycle reads: those whose criteria it asks, and
    /// those that changed something.
    fn children(&self, all: &mut Gathered) {
        let own = all.sources.iter().filter(|it| it.role == Role::Child);
        let mut names: Vec<String> = own.map(|it| it.reference.clone()).collect();
        if self.earlier.is_empty() {
            for step in &self.table.steps {
                if step.issue.is_none() && step.state != StepState::Dropped {
                    names.push(step.name.clone());
                }
            }
        }
        names.extend(all.changes.iter().map(|it| it.child.clone()));
        // An issue that couldn't be read is a child too.
        for name in names {
            if !all.children.iter().any(|it| it.name == name) {
                all.children.push(child(&self.table, &name));
            }
        }
    }
}
