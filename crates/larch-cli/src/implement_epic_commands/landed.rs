//! What the epic landed, as a run of protocol 3 records it (#9561): where a
//! step's project stands before the step starts, how each PR landed as soon as
//! a command leaves its step landed, and `landed`, which reads all of it again.
//!
//! The rules live in [`larch_core::implement_epic::landed`]. This module asks
//! the forge about the PRs and fetches their commits into a throwaway bare
//! clone, so no record needs a clone of the run. Every function does nothing
//! under protocol 2.

use super::{
    ImplementEpicCommand, Outcome, Run, RunArgs, StepOnlyArgs, Verb,
    binding::with_forge,
    lift_carry::{Bare, BareGit},
    merge_target::logged_heads,
    programs, progress,
    recording::StateLock,
};
use larch_core::implement_epic::{
    blocks::DurableState,
    forge::{ChangeRequest, ChangeState, FailureKind, RunForge},
    identity::{ObjectSource, Target, head_ref},
    landed::{self, Landed, Landing, Merged, Sure, patch_of},
    lift_carry::CarryGit as _,
    protocol,
    table::{StateTable, Step, project_of},
};
use std::{collections::BTreeMap, time::Duration};

/// The run's copy of the record, in the state block's own tables.
const LANDED: &str = "landed";

/// How often a target that doesn't show a merge yet is fetched again.
const LATE_READS: u32 = 3;

/// Keep in the new `run` what the epic's state says it landed.
///
/// # Errors
/// Fails on a file error.
pub(super) fn begin(run: &Run, state: Option<&DurableState>) -> Result<(), String> {
    if !protocol::keeps_landings(run.protocol()?) {
        return Ok(());
    }
    let landed = state.and_then(|state| state.landed.clone());
    run.write(LANDED, &landed.unwrap_or_default().render())
}

/// What the run's epic landed: `None` under protocol 2.
///
/// # Errors
/// Refuses a file that is missing or damaged.
pub(super) fn of_run(run: &Run) -> Result<Option<Landed>, String> {
    if !protocol::keeps_landings(run.protocol()?) {
        return Ok(None);
    }
    read(run).map(Some)
}

fn read(run: &Run) -> Result<Landed, String> {
    Landed::parse(&run.read_kept(LANDED)?)
        .map_err(|why| format!("{}: {why}", run.dir.join(LANDED).display()))
}

/// Refuse to start `step` while a record it builds on is missing.
///
/// # Errors
/// That refusal.
pub(super) fn check_start(run: &Run, table: &StateTable, step: &Step) -> Result<(), String> {
    of_run(run)?.map_or(Ok(()), |landed| landed::check_start(table, &landed, step))
}

/// Before a command that can start a step: record the landings still owed, and
/// where the step's project stands when no step of it started before.
///
/// # Errors
/// The project's branch can't be read, or a file error.
pub(super) fn before(command: &ImplementEpicCommand) -> Result<(), String> {
    use ImplementEpicCommand as C;
    let (run, name) = match command {
        C::Step(args) if args.operation == "start" => (&args.run, &args.step),
        C::Brief(args) if !args.step.is_empty() => (&args.run, &args.step),
        C::Chore(StepOnlyArgs { run, step }) | C::ReformatDo(StepOnlyArgs { run, step }) => {
            (run, step)
        }
        _ => return Ok(()),
    };
    // A path that is no run directory is left to the verb to refuse.
    let Ok(run) = Run::open(run) else {
        return Ok(());
    };
    let Some(landed) = of_run(&run)? else {
        return Ok(());
    };
    progress::check_start(&run)?;
    let table = run.table()?;
    let project = table
        .get(name)
        .and_then(|step| step.issue.as_deref())
        .and_then(project_of)
        .filter(|project| !landed.has_start(project));
    if project.is_none() && landed::owed(&table, &landed).is_empty() {
        return Ok(());
    }
    with_forge(&run.epic(), async |forge, _| {
        // What stays owed is refused by the start itself, when it matters there.
        record_owed(forge, &run).await?;
        let Some(project) = project else {
            return Ok(());
        };
        let failed =
            |why: String| format!("where {project} stands before {name} can't be read: {why}");
        let settings = forge.settings(project).await;
        let branch = settings
            .map_err(|error| failed(error.to_string()))?
            .default_branch;
        let tip = forge.branch(project, &branch).await;
        let tip = tip
            .map_err(|error| failed(error.to_string()))?
            .ok_or_else(|| failed(format!("it has no branch {branch}")))?;
        let _lock = StateLock::take(&run, name)?;
        let mut landed = read(&run)?;
        landed.starts(project, &branch, &tip.head, name);
        run.write(LANDED, &landed.render())
    })
}

/// The run of a command that can leave a step landed.
fn lands(command: &ImplementEpicCommand) -> Option<Run> {
    use ImplementEpicCommand as C;
    let run = match command {
        C::Step(args) => &args.run,
        C::Record(args) => &args.run,
        C::Land(args) => &args.run,
        C::LandRecord(args) => &args.run,
        C::PostMerge(args) => &args.run,
        C::ReformatRecord(args) => &args.run,
        C::Next(args) => &args.run,
        C::SkillRecord(args) | C::SettleMerged(args) | C::Chore(args) | C::ReformatDo(args) => {
            &args.run
        }
        _ => return None,
    };
    Run::open(run).ok()
}

/// Carry out `command` by `verb`, and then record how the PRs of the steps it
/// left landed came in. The command's own work is done by then, so what can't
/// be recorded yet is a line of its answer, and the next such command tries it
/// again.
///
/// # Errors
/// As `verb`.
pub(super) fn after(
    command: ImplementEpicCommand,
    verb: impl FnOnce(ImplementEpicCommand) -> Verb,
) -> Verb {
    let run = lands(&command);
    let mut outcome = verb(command)?;
    if let Some(run) = run {
        let recorded = of_run(&run).and_then(|landed| {
            let Some(landed) = landed else {
                return Ok(Vec::new());
            };
            if landed::owed(&run.table()?, &landed).is_empty() {
                return Ok(Vec::new());
            }
            with_forge(&run.epic(), async |forge, _| record_owed(forge, &run).await)
        });
        // The answer's last line stays last: callers read it.
        let lines = recorded.unwrap_or_else(|why| vec![format!("landed unrecorded: {why}")]);
        let at = outcome.lines.len().saturating_sub(1);
        outcome.lines.splice(at..at, lines);
    }
    Ok(outcome)
}

/// Record each merged PR of the run's steps that has no record yet, as the
/// forge shows it now. Gives a line for each that stays owed.
///
/// # Errors
/// A run file that can't be read or written.
pub(super) async fn record_owed(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let Some(landed) = of_run(run)? else {
        return Ok(Vec::new());
    };
    let table = run.table()?;
    let mut lines = Vec::new();
    let mut works = Vec::new();
    for (name, pr) in landed::owed(&table, &landed) {
        let step = table.get(&name).ok_or("no such step")?;
        let reviewed = reviewed_head(run, step, &pr);
        match work(forge, (&run.epic(), &table), step, &pr, reviewed).await {
            Ok(work) => works.push(work),
            Err(why) => lines.push(owes(&pr, &why)),
        }
    }
    if works.is_empty() {
        return Ok(lines);
    }
    let recorded = in_git(|| {
        let mut places = Places::default();
        for work in &works {
            // One that fails is told where its landing is recorded.
            let _ = places.of(work);
        }
        let _lock = StateLock::take(run, LANDED)?;
        let mut landed = read(run)?;
        let mut lines = Vec::new();
        for work in &works {
            // Another command may have recorded it meanwhile.
            if landed.get(&work.merged.pr).is_none()
                && let Err(why) = add(&mut landed, &mut places, work)
            {
                lines.push(owes(&work.merged.pr, &why));
            }
        }
        run.write(LANDED, &landed.render())?;
        Ok(lines)
    })?;
    lines.extend(recorded);
    Ok(lines)
}

fn owes(pr: &str, why: &str) -> String {
    format!("landed {pr} unrecorded: {why}")
}

/// The head that the review of `pr` agreed to. A landing writes the head it
/// merged into the step's row, so the log's last `agreed` line goes first.
fn reviewed_head(run: &Run, step: &Step, pr: &str) -> Option<String> {
    let at = step.mr.iter().position(|one| one == pr)?;
    let logged = logged_heads(&run.dir.join("steps").join(&step.name));
    let heads = if logged.len() == step.mr.len() {
        &logged
    } else {
        &step.head
    };
    heads.get(at).cloned()
}

/// One PR to record, and where its commits are.
struct Work {
    merged: Merged,
    /// The clone URL of its project.
    url: String,
    /// The ref that holds its landed commits: its target branch, or the head of
    /// the PR it merged into.
    on: String,
    head_ref: String,
    /// Why none of its commits can be told, where the forge says so already.
    unknown: Option<String>,
}

/// What the forge says of `pr`, of `step` in the epic and table `of`.
///
/// # Errors
/// Why it can't be read now.
async fn work(
    forge: &dyn RunForge,
    (epic, table): (&str, &StateTable),
    step: &Step,
    pr: &str,
    reviewed: Option<String>,
) -> Result<Work, String> {
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR"))?;
    let mut work = Work {
        merged: Merged {
            pr: pr.to_owned(),
            step: step.name.clone(),
            reviewed,
            left: landed::left(step),
            // Another project's files are not named to the epic's readers.
            named: project_of(epic) == Some(project),
            ..Merged::default()
        },
        url: String::new(),
        on: String::new(),
        head_ref: head_ref(forge.kind(), pr)?,
        unknown: None,
    };
    let change = match forge.read_change(pr).await {
        Ok(change) => change,
        Err(error) if error.kind == FailureKind::NotFound => {
            work.unknown = Some("the forge doesn't have the PR".to_owned());
            return Ok(work);
        }
        Err(error) => return Err(error.to_string()),
    };
    let settings = forge.settings(project).await;
    let settings = settings.map_err(|error| error.to_string())?;
    work.url = settings.clone_url;
    work.on = format!("refs/heads/{}", change.base);
    if change.state != ChangeState::Merged {
        work.unknown = Some("the forge doesn't show it merged".to_owned());
    } else if change.base != settings.default_branch {
        if let Some(outer) = outer_of(forge, table, pr, &change.base).await? {
            work.on = head_ref(forge.kind(), &outer.reference)?;
            work.merged.outer = Some((outer.reference, outer.head));
        } else if forge
            .branch(project, &change.base)
            .await
            .map_err(|error| error.to_string())?
            .is_none()
        {
            work.unknown = Some("its target branch is gone".to_owned());
        }
    }
    work.merged.text = format!("{}\n\n{}", change.title, change.description);
    work.merged.branch = change.base;
    work.merged.head = change.head;
    work.merged.commit = change.merge_commit.or(change.squash_commit);
    work.merged.base = change.base_commit.or(change.merge_base);
    Ok(work)
}

/// The epic's own PR, in the project of `pr`, from the branch `base`.
///
/// # Errors
/// A PR that can't be read now.
async fn outer_of(
    forge: &dyn RunForge,
    table: &StateTable,
    pr: &str,
    base: &str,
) -> Result<Option<ChangeRequest>, String> {
    let project = project_of(pr);
    for other in table.steps.iter().flat_map(|step| &step.mr) {
        if other == pr || project_of(other) != project {
            continue;
        }
        match forge.read_change(other).await {
            Ok(change) if change.branch == base && change.source_project.as_deref() == project => {
                return Ok(Some(change));
            }
            Ok(_) => {}
            Err(error) if error.kind == FailureKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(None)
}

/// Run Git work, which has runtimes of its own, on a thread apart from the
/// forge call's.
///
/// # Errors
/// As the work.
fn in_git<T: Send>(work: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    let result = std::thread::scope(|scope| scope.spawn(programs::handed_on(work)).join());
    programs::joined(result, "the Git work of a landing's record")?
}

/// The bare clones of the refs that landings are on, each fetched once.
#[derive(Default)]
struct Places(BTreeMap<(String, String), Bare>);

impl Places {
    /// The clone that holds the ref `work` landed on.
    ///
    /// # Errors
    /// The ref can't be fetched.
    fn of(&mut self, work: &Work) -> Result<&Bare, String> {
        let key = (work.url.clone(), work.on.clone());
        if !self.0.contains_key(&key) {
            let bare = Bare::fetch(&ObjectSource {
                url: work.url.clone(),
                head_ref: work.on.clone(),
                target: Target::Commit(String::new()),
            })?;
            self.0.insert(key.clone(), bare);
        }
        self.0.get(&key).ok_or_else(|| "no clone".to_owned())
    }

    /// The clone, with what `work` names in it, and the commit its ref is at.
    ///
    /// # Errors
    /// The ref can't be fetched or read.
    fn tip(&mut self, work: &Work) -> Result<(&Bare, String), String> {
        const TIP: &str = "refs/larch/head";
        let bare = self.of(work)?;
        // A head the forge no longer gives leaves the landing less certain.
        let _ = bare.fetch_ref(&work.head_ref, "refs/larch/change");
        let merged = &work.merged;
        for commit in [
            Some(&merged.head),
            merged.commit.as_ref(),
            merged.base.as_ref(),
        ] {
            let _ = commit.and_then(|commit| bare.read(commit));
        }
        let read = || {
            bare.read(TIP)
                .ok_or_else(|| format!("{} can't be read", work.on))
        };
        let mut tip = read()?;
        if let (Some(commit), None) = (&merged.commit, &merged.outer) {
            for _ in 0..LATE_READS {
                // Git may still serve the branch as it was before the merge.
                let late = commit != &tip
                    && BareGit::open(bare)?
                        .is_ancestor(&tip, commit)
                        .unwrap_or(false);
                if !late {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2));
                bare.fetch_ref(&work.on, TIP)?;
                tip = read()?;
            }
        }
        Ok((bare, tip))
    }
}

/// Record `work` in `landed`, which stays as it was when that fails.
///
/// # Errors
/// Why its commits can't be fetched now.
fn add(landed: &mut Landed, places: &mut Places, work: &Work) -> Result<(), String> {
    if let Some(why) = &work.unknown {
        landed.unknown(&work.merged, why);
        return Ok(());
    }
    let (bare, tip) = places.tip(work)?;
    let mut merged = work.merged.clone();
    merged.tip = tip;
    let mut added = landed.clone();
    added.add(&BareGit::open(bare)?, &merged)?;
    *landed = added;
    Ok(())
}

/// Read again how everything in `landed` stands, with the merged PRs of any
/// step of `table` that it lacks: the record as the forge and its commits give
/// it now, and a line for each landing and for what differs from `landed`. It
/// needs no run and no clone.
///
/// # Errors
/// What can't be read now: nothing is known of the epic then.
pub(super) async fn read_again(
    forge: &dyn RunForge,
    epic: &str,
    table: &StateTable,
    landed: &Landed,
) -> Result<(Landed, Vec<String>), String> {
    let mut works = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for step in &table.steps {
        for (at, pr) in step.mr.iter().enumerate() {
            if seen.contains(&pr) {
                continue;
            }
            seen.push(pr);
            let kept = landed.get(pr);
            let reviewed = kept.map_or_else(
                || step.head.get(at).cloned(),
                |landing| landing.reviewed.clone(),
            );
            let found = work(forge, (epic, table), step, pr, reviewed).await;
            let mut found = found.map_err(|why| format!("{pr} can't be read: {why}"))?;
            if let Some(landing) = kept {
                // What a step carried on when it landed stays with it.
                found.merged.left.clone_from(&landing.left);
            } else if found.unknown.is_some() && !step.state.is_landed() {
                continue;
            }
            works.push(found);
        }
    }
    let gone = |landing: &&Landing| !seen.contains(&&landing.pr);
    let mut lines: Vec<String> = landed
        .landings
        .iter()
        .filter(gone)
        .map(|landing| format!("changed {}: no step has it", landing.pr))
        .collect();
    let (again, told) = in_git(|| {
        let mut again = landed.clone();
        let mut places = Places::default();
        let mut lines = Vec::new();
        for work in &works {
            let pr = &work.merged.pr;
            let missing = |landing: &Landing, places: &mut Places| {
                let (bare, tip) = places.tip(work)?;
                patch_of(&BareGit::open(bare)?, landing, &tip).map(drop)
            };
            let kept = landed.get(pr).filter(|landing| landing.range().is_some());
            if let Some(kept) = kept.filter(|_| work.unknown.is_none())
                && let Err(why) = missing(kept, &mut places)
            {
                lines.push(format!("changed {pr}: {why}"));
            }
            add(&mut again, &mut places, work).map_err(|why| format!("{pr}: {why}"))?;
        }
        Ok((again, lines))
    })?;
    lines.extend(told);
    for now in &again.landings {
        lines.extend(
            landed
                .get(&now.pr)
                .and_then(|before| difference(before, now)),
        );
        lines.push(shown(&again, now));
    }
    Ok((again, lines))
}

fn difference(before: &Landing, now: &Landing) -> Option<String> {
    let differs = [
        ("commits", before.range() != now.range()),
        ("head", before.head != now.head),
        ("patch", before.identity != now.identity),
        ("text", before.text != now.text),
        ("certainty", before.sure != now.sure),
    ];
    let names: Vec<&str> = differs
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect();
    (!names.is_empty()).then(|| format!("changed {}: its {}", now.pr, names.join(", ")))
}

fn shown(landed: &Landed, landing: &Landing) -> String {
    let mut line = format!("landing {} {}", landing.pr, landing.how.as_str());
    if let Some((before, last)) = landing.range() {
        line = format!("{line} {before}..{last}");
    }
    if let Some(outer) = &landing.within {
        line = format!("{line} within {outer}");
    }
    if !matches!(landing.sure, Sure::Unknown(_)) {
        line = format!("{line} {}", landed.standing(&landing.pr));
    }
    format!("{line} {}", landing.sure)
}

/// `landed`: read again all that the epic landed, keep it, and print it.
///
/// # Errors
/// Refuses a run of protocol 2, and what can't be read now, changing nothing.
pub(super) fn landed(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let Some(before) = of_run(&run)? else {
        return Err("an epic of protocol 2 keeps no record of what it landed".to_owned());
    };
    let table = run.table()?;
    let (again, lines) = with_forge(&run.epic(), async |forge, _| {
        read_again(forge, &run.epic(), &table, &before).await
    })?;
    let _lock = StateLock::take(&run, LANDED)?;
    if read(&run)? != before {
        return Err("a landing was recorded meanwhile: run `landed` again".to_owned());
    }
    run.write(LANDED, &again.render())?;
    Ok(Outcome::ok(lines))
}
