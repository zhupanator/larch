//! What the epic landed, as a run of protocol 3 records it (#9561): where a
//! step's project stands before the step starts, how each PR landed as soon as
//! a command leaves its step landed, and `landed`, which reads all of it again.
//!
//! The rules live in [`larch_core::implement_epic::landed`]. This module asks
//! the forge about the PRs and fetches their commits into a throwaway bare
//! clone, so no record needs a clone of the run. Every function does nothing
//! under protocol 2.

use super::{
    ImplementEpicCommand, Outcome, Run, RunArgs, StepOnlyArgs, Verb, allowance,
    attempts::newest_landing,
    binding::with_forge,
    epic_snapshot,
    lift_carry::{Bare, BareGit, lacks_commit},
    merge_target::logged_heads,
    programs, progress,
    recording::StateLock,
    steps,
};
use larch_core::implement_epic::{
    blocks::DurableState,
    epic_snapshot::{Change, Gathered},
    forge::{ChangeRequest, ChangeState, Failure, FailureKind, RunForge},
    identity::{ObjectSource, Target, head_ref},
    landed::{self, Landed, Landing, Merged, Sure},
    lift_carry::CarryGit as _,
    protocol,
    table::{StateTable, Step, StepKind, project_of},
    timeline::is_full_sha,
    withheld_words,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

/// The run's copy of the record, in the state block's own tables.
const LANDED: &str = "landed";

/// Where a throwaway clone has the ref that it was made for.
const TIP: &str = "refs/larch/head";

/// How often a target that doesn't show a merge yet is fetched again.
const LATE_READS: u32 = 3;
const LATE_WAIT: Duration = Duration::from_secs(2);

/// Keep in the new `run` what the epic's state says it landed, and what an
/// `earlier` run, one up to that session of the loop in that folder, recorded
/// and ended before it was kept.
///
/// # Errors
/// Fails on a file error, and on a record of an earlier run that is damaged.
pub(super) fn begin(
    run: &Run,
    state: Option<&DurableState>,
    earlier: Option<(&Path, u32)>,
) -> Result<(), String> {
    if !protocol::keeps_landings(run.protocol()?) {
        return Ok(());
    }
    let landed = state.and_then(|state| state.landed.clone());
    let mut landed = landed.unwrap_or_default();
    if let Some((dir, last)) = earlier {
        // The newest has what it took from those before it.
        for session in (1..=last).rev() {
            for dir in allowance::issued_runs(dir, session)?.into_iter().rev() {
                // One of protocol 2 has none, and a run's folder may be gone.
                if dir != run.dir && dir.join(LANDED).exists() {
                    landed.adopt(read(&Run { dir })?);
                }
            }
        }
    }
    run.write(LANDED, &landed.render())
}

/// Give the withheld branches of `landed` their names again, as the forge has
/// them: a landing's is the one that its PR merged into, and one that nothing
/// landed on is where a step starts, the project's default branch. One that
/// can't be read now, or can't be that one, stays withheld.
pub(super) async fn name_branches(forge: &dyn RunForge, landed: &mut Landed) {
    for (project, withheld) in withheld_words::branches(landed) {
        let own = landed.landings.iter();
        let own = own.filter(|it| it.project() == project && it.branch == withheld);
        let prs: Vec<String> = own.map(|landing| landing.pr.clone()).collect();
        let mut name = None;
        for pr in &prs {
            if let Ok(change) = forge.read_change(pr).await {
                name = Some(change.base);
                break;
            }
        }
        if prs.is_empty() {
            let settings = forge.settings(&project).await.ok();
            name = (settings.map(|settings| settings.default_branch))
                .filter(|name| !withheld_words::PLAIN_BRANCHES.contains(&name.as_str()));
        }
        if let Some(name) = name {
            landed.rename_branch(&project, &withheld, &name);
        }
    }
}

/// [`name_branches`] of the `run`'s record, where the forge could not tell them
/// before.
///
/// # Errors
/// A record that can't be read or written.
pub(super) async fn name_again(forge: &dyn RunForge, run: &Run) -> Result<(), String> {
    let Some(mut named) = of_run(run)? else {
        return Ok(());
    };
    if withheld_words::branches(&named).is_empty() {
        return Ok(());
    }
    name_branches(forge, &mut named).await;
    let _lock = StateLock::take(run, LANDED)?;
    let mut landed = read(run)?;
    // Another command may have recorded one meanwhile: that is kept.
    landed.name_by(&named);
    run.write(LANDED, &landed.render())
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
    of_run(run)?.map_or(Ok(()), |landed| {
        landed::check_start(&run.epic(), table, &landed, step)
    })
}

/// Before a command that can start a step, and before anything it does for the
/// step: record the landings still owed, and where each project of the step
/// stands when no step of it started before.
///
/// # Errors
/// A project's branch can't be read, a record that the step builds on is still
/// missing, or a file error.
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
    let Some(step) = table.get(name) else {
        return Ok(());
    };
    let epic = run.epic();
    let mut projects = landed::projects(&epic, &table, step);
    projects.retain(|project| !landed.has_start(project));
    if projects.is_empty() && landed::owed(&table, &landed).is_empty() {
        return Ok(());
    }
    with_forge(&run.epic(), async |forge, _| {
        let owed = record_owed(forge, &run).await?;
        for project in projects {
            keep_start(forge, &run, project, name).await?;
        }
        landed::check_start(&epic, &table, &read(&run)?, step)
            .map_err(|why| [vec![why], owed].concat().join("; "))
    })
}

/// Keep where the default branch of `project` stands before `step` changes it.
///
/// # Errors
/// The branch can't be read, or a file error.
async fn keep_start(
    forge: &dyn RunForge,
    run: &Run,
    project: &str,
    step: &str,
) -> Result<(), String> {
    let failed = |why: String| format!("where {project} stands before {step} can't be read: {why}");
    let settings = forge.settings(project).await;
    let branch = settings
        .map_err(|error| failed(error.to_string()))?
        .default_branch;
    let tip = forge.branch(project, &branch).await;
    let tip = tip
        .map_err(|error| failed(error.to_string()))?
        .ok_or_else(|| failed(format!("it has no branch {branch}")))?;
    let _lock = StateLock::take(run, step)?;
    let mut landed = read(run)?;
    landed.starts(project, &branch, &tip.head, step);
    run.write(LANDED, &landed.render())
}

/// `reports --project`: a skill step names a `project` that it found, before its
/// first change there. Gives `started <project>`, or `known <project>` where a
/// step's look at it is on record.
///
/// # Errors
/// Refuses under protocol 2, for a step that is no skill's, and what is no
/// project; else as [`keep_start`].
pub(super) fn name_project(step_dir: &Path, project: &str) -> Verb {
    let (run, step) = steps::step_of(step_dir)?;
    let Some(landed) = of_run(&run)? else {
        return Err("--project is protocol 3's: this run keeps no such record".to_owned());
    };
    let table = run.table()?;
    if super::named_step(&table, &step)?.kind != StepKind::Skill {
        return Err(format!(
            "{step} is no skill step: its issue names its project"
        ));
    }
    // What a change of it would be called tells whether it is one.
    let of_it = [format!("{project}#1"), format!("{project}!1")];
    if !of_it
        .iter()
        .any(|change| project_of(change) == Some(project))
    {
        return Err("--project names no project: give its path on the forge".to_owned());
    }
    if landed.has_start(project) {
        return Ok(Outcome::ok(vec![format!("known {project}")]));
    }
    with_forge(&run.epic(), async |forge, _| {
        keep_start(forge, &run, project, &step).await
    })?;
    Ok(Outcome::ok(vec![format!("started {project}")]))
}

/// The run of a command that can leave a step landed, and whose answer may have
/// more lines: `land` and `reformat-do` are held to a digest of theirs, and
/// `land-record` or `next` follows them.
fn lands(command: &ImplementEpicCommand) -> Option<Run> {
    use ImplementEpicCommand as C;
    let run = match command {
        C::Step(args) => &args.run,
        C::Record(args) => &args.run,
        C::LandRecord(args) => &args.run,
        C::PostMerge(args) => &args.run,
        C::ReformatRecord(args) => &args.run,
        C::Next(args) => &args.run,
        C::SkillRecord(args) | C::SettleMerged(args) | C::Chore(args) => &args.run,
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
    name_again(forge, run).await?;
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
        settle(&mut places, &mut works);
        at_last(&mut places, &landed, &mut works);
        for work in &works {
            // One that fails is told where its landing is recorded.
            if work.unknown.is_none() {
                let _ = places.of(work);
            }
        }
        let _lock = StateLock::take(run, LANDED)?;
        let mut landed = read(run)?;
        // Another command may have recorded one meanwhile.
        let works: Vec<&Work> = works
            .iter()
            .filter(|work| landed.get(&work.merged.pr).is_none())
            .collect();
        let (_, failed) = add(&mut landed, &mut places, &works);
        run.write(LANDED, &landed.render())?;
        let lines: Vec<String> = failed.iter().map(|(pr, why)| owes(pr, why)).collect();
        Ok((lines, brought(run, (&landed, &table), &mut places, &works)))
    })?;
    let (owing, brought) = recorded;
    lines.extend(owing);
    // The landing is on record by now, so nothing here fails it.
    match brought {
        Ok(brought) if brought.changes.is_empty() => {}
        Ok(brought) => match epic_snapshot::grow(forge, run, brought).await {
            Ok(unread) => lines.extend(unread),
            Err(why) => lines.push(format!("grown unrecorded: {why}")),
        },
        Err(why) => lines.push(format!("grown unrecorded: {why}")),
    }
    Ok(lines)
}

/// The changes that `works` brought, and what their steps carry on, of those that
/// `landed` has.
///
/// # Errors
/// One that can't be read.
fn brought(
    run: &Run,
    (landed, table): (&Landed, &StateTable),
    places: &mut Places,
    works: &[&Work],
) -> Result<Gathered, String> {
    let mut all = Gathered::default();
    for work in works {
        let Some(landing) = landed.get(&work.merged.pr) else {
            continue;
        };
        let child = epic_snapshot::child_of(table, &landing.step);
        let (of, text) = ((landed, landing), &work.merged.text);
        let change = if work.unknown.is_none() {
            let bare = places.of(work)?;
            let tip = bare.read(TIP).ok_or("the target can't be read")?;
            Change::of(&BareGit::open(bare)?, of, &child, text, &tip)
        } else {
            Change::with(of, &child, text, &[])
        };
        all.changes
            .push(change.map_err(|why| format!("{}: {why}", landing.pr))?);
        all.carried.extend(epic_snapshot::named_by(run, landing)?);
    }
    Ok(all)
}

fn owes(pr: &str, why: &str) -> String {
    format!("landed {pr} unrecorded: {why}")
}

/// The head that a review agreed to for a PR.
enum Reviewed {
    /// A landing was given it for this PR, and was checked and recorded.
    Landed(String),
    /// The log's last `agreed` line has it at the PR's place. The step may have
    /// had another PR there, so it has to be in the history of this one's head.
    Logged(String),
}

/// The head that the review of `pr` agreed to. The step's row proves none: a
/// merge that nobody reviewed gets there too.
fn reviewed_head(run: &Run, step: &Step, pr: &str) -> Option<Reviewed> {
    let of = |prs: &[String], heads: &[String]| {
        let at = prs.iter().position(|one| one == pr)?;
        heads.get(at).filter(|_| heads.len() == prs.len()).cloned()
    };
    let landing = newest_landing(run, &step.name).ok().flatten();
    // One that was refused proves nothing.
    let landing = landing
        .filter(|it| it.accepted || it.end.as_ref().is_some_and(|end| end.merged))
        .and_then(|it| of(&it.prs, &it.heads));
    let logged = || {
        of(
            &step.mr,
            &logged_heads(&run.dir.join("steps").join(&step.name)),
        )
    };
    landing
        .map(Reviewed::Landed)
        .or_else(|| logged().map(Reviewed::Logged))
}

/// Why no commit of a landing can be told where its branch was deleted, and the forge
/// hasn't got its commit either.
pub(super) const GONE: &str = "its target branch is gone";

/// One PR to record, and where its commits are.
struct Work {
    merged: Merged,
    /// The [`Reviewed::Logged`] head.
    logged: Option<String>,
    /// The clone URL of its project.
    url: String,
    /// The ref that holds its landed commits: its target branch, or the head of
    /// the PR it merged into.
    on: String,
    /// The commit that the forge shows this ref at.
    at: String,
    head_ref: String,
    /// The epic's own merged PRs from its target branch: one of them may have brought it
    /// on. [`settle`] finds out which.
    outers: Vec<Outer>,
    /// Why none of its commits can be told, where the forge says so already.
    unknown: Option<String>,
    /// Why nobody can tell now what it came in with.
    unread: Option<String>,
}

/// A merged PR from the branch that another one goes into.
struct Outer {
    pr: String,
    head: String,
    head_ref: String,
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
    reviewed: Option<Reviewed>,
) -> Result<Work, String> {
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR"))?;
    let (reviewed, logged) = match reviewed {
        Some(Reviewed::Landed(head)) => (Some(head), None),
        Some(Reviewed::Logged(head)) => (None, Some(head)),
        None => (None, None),
    };
    let mut work = Work {
        logged,
        merged: Merged {
            reviewed,
            pr: pr.to_owned(),
            step: step.name.clone(),
            left: landed::left(step),
            // Another project's files are not named to the epic's readers.
            named: project_of(epic) == Some(project),
            ..Merged::default()
        },
        url: String::new(),
        on: String::new(),
        at: String::new(),
        head_ref: head_ref(forge.kind(), pr)?,
        outers: Vec::new(),
        unknown: None,
        unread: None,
    };
    let said = |error: Failure| error.to_string();
    let mut change = match forge.read_change(pr).await {
        Ok(change) => change,
        Err(error) if error.kind == FailureKind::NotFound => {
            work.unknown = Some("the forge doesn't have the PR".to_owned());
            return Ok(work);
        }
        Err(error) => return Err(said(error)),
    };
    let merged = |change: &ChangeRequest| change.state == ChangeState::Merged;
    // GitLab names the commit of a fast-forward once its branch shows it.
    for _ in 0..LATE_READS {
        if !merged(&change) || commit_of(&change).is_some() {
            break;
        }
        tokio::time::sleep(LATE_WAIT).await;
        change = forge.read_change(pr).await.map_err(said)?;
    }
    let settings = forge.settings(project).await.map_err(said)?;
    work.url = settings.clone_url;
    work.on = format!("refs/heads/{}", change.base);
    if merged(&change) {
        if change.base != settings.default_branch {
            work.outers = outers_of(forge, table, pr, &change.base).await?;
        }
        match forge.branch(project, &change.base).await.map_err(said)? {
            Some(branch) => work.at = branch.head,
            None => work.unknown = Some(GONE.to_owned()),
        }
    } else {
        work.unknown = Some("the forge doesn't show it merged".to_owned());
    }
    work.merged.commit = commit_of(&change).cloned();
    // A stack's PR is never from the default branch.
    let own = change.source_project.as_deref() == Some(project);
    work.merged.source = (own && change.branch != settings.default_branch).then_some(change.branch);
    work.merged.text = format!("{}\n\n{}", change.title, change.description);
    work.merged.branch = change.base;
    work.merged.head = change.head;
    work.merged.base = change.base_commit.or(change.merge_base);
    Ok(work)
}

pub(super) fn commit_of(change: &ChangeRequest) -> Option<&String> {
    change
        .merge_commit
        .as_ref()
        .or(change.squash_commit.as_ref())
}

/// The epic's own merged PRs, in the project of `pr`, from the branch `base`. Only git
/// tells whether one of them has the commits of `pr`.
///
/// # Errors
/// A PR that can't be read now.
async fn outers_of(
    forge: &dyn RunForge,
    table: &StateTable,
    pr: &str,
    base: &str,
) -> Result<Vec<Outer>, String> {
    let project = project_of(pr);
    let mut all = Vec::new();
    for other in table.steps.iter().flat_map(|step| &step.mr) {
        if other == pr || project_of(other) != project {
            continue;
        }
        match forge.read_change(other).await {
            Ok(change)
                if change.branch == base
                    && change.source_project.as_deref() == project
                    && change.state == ChangeState::Merged =>
            {
                all.push(Outer {
                    head_ref: head_ref(forge.kind(), other)?,
                    pr: other.clone(),
                    head: change.head,
                });
            }
            Ok(_) => {}
            Err(error) if error.kind == FailureKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(all)
}

/// Put each of `works` into the PR that brought it on: the first of its
/// [`Work::outers`] whose head has its commit. One that is in none of them landed on its
/// own target.
fn settle(places: &mut Places, works: &mut [Work]) {
    for work in works {
        let Some(commit) = work.merged.commit.clone() else {
            continue;
        };
        for outer in std::mem::take(&mut work.outers) {
            match places.has(&work.url, &outer, &commit) {
                Ok(true) => {
                    work.on = outer.head_ref;
                    work.at.clone_from(&outer.head);
                    work.merged.outer = Some((outer.pr, outer.head));
                    work.unknown = None;
                    work.unread = None;
                    break;
                }
                Ok(false) => {}
                Err(why) => work.unread = Some(why),
            }
        }
    }
}

/// Read the target branch of each of `works` that is gone at the last commit known of it:
/// what `landed` saw there, or what landed there since. It holds all the others. One whose
/// commits are on record isn't read again.
fn at_last(places: &mut Places, landed: &Landed, works: &mut [Work]) {
    let is_known = |pr: &str| landed.get(pr).and_then(Landing::range).is_some();
    let is_gone = |it: &Work| {
        it.unknown.as_deref() == Some(GONE) && it.unread.is_none() && !is_known(&it.merged.pr)
    };
    let gone = works.iter().filter(|it| is_gone(it));
    let gone: BTreeSet<(String, String, String)> = gone
        .filter_map(|it| {
            let project = project_of(&it.merged.pr)?.to_owned();
            Some((it.url.clone(), project, it.merged.branch.clone()))
        })
        .collect();
    for (url, project, branch) in gone {
        let mut own: Vec<&mut Work> = (works.iter_mut())
            .filter(|it| is_gone(it) && it.url == url && it.merged.branch == branch)
            .collect();
        let seen = landed.target(&project, &branch).map(|it| it.seen.clone());
        let all = own.iter().filter_map(|it| it.merged.commit.clone());
        let last = places.last(&url, &all.chain(seen).collect());
        for work in &mut own {
            match &last {
                Ok(Some((last, known))) => {
                    if (work.merged.commit.as_ref()).is_some_and(|it| known.contains(it)) {
                        work.on.clone_from(last);
                        work.at.clone_from(last);
                        work.unknown = None;
                    }
                }
                Ok(None) => {}
                Err(why) => work.unread = Some(why.clone()),
            }
        }
    }
}

/// Run Git work, which has runtimes of its own, on a thread apart from the
/// forge call's.
///
/// # Errors
/// As the work.
pub(super) fn in_git<T: Send>(
    work: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    let result = std::thread::scope(|scope| scope.spawn(programs::handed_on(work)).join());
    programs::joined(result, "the Git work of a landing")?
}

/// The bare clones of the refs that landings are on, each fetched once.
#[derive(Default)]
struct Places(BTreeMap<(String, String), Bare>);

impl Places {
    /// The clone that holds the ref `work` landed on.
    ///
    /// # Errors
    /// The ref can't be fetched.
    fn of(&mut self, work: &Work) -> Result<&mut Bare, String> {
        self.at(&work.url, &work.on)
    }

    /// Whether the head of `outer`, in the repository at `url`, has `commit`.
    ///
    /// # Errors
    /// The head can't be fetched.
    fn has(&mut self, url: &str, outer: &Outer, commit: &str) -> Result<bool, String> {
        let bare = self.at(url, &outer.head_ref)?;
        if bare.read(&outer.head).is_none() {
            return Err(format!("git doesn't show the head {} yet", outer.head));
        }
        // A commit that the clone doesn't hold is not in it.
        let git = BareGit::open(bare)?;
        Ok(git.is_ancestor(commit, &outer.head).unwrap_or(false))
    }

    /// The one of `all` that holds each other one of them that the repository at `url`
    /// has, with those that it has.
    ///
    /// # Errors
    /// The repository can't be read now.
    fn last(
        &mut self,
        url: &str,
        all: &BTreeSet<String>,
    ) -> Result<Option<(String, BTreeSet<String>)>, String> {
        let mut on = None;
        for commit in all {
            match self.at(url, commit) {
                Ok(_) => {
                    on = Some(commit);
                    break;
                }
                Err(why) if lacks_commit(&why) => {}
                Err(why) => return Err(why),
            }
        }
        let Some(on) = on else {
            return Ok(None);
        };
        let bare = self.at(url, on)?;
        let mut known = BTreeSet::new();
        for commit in all {
            known.extend(bare.find(commit)?);
        }
        let git = BareGit::open(bare)?;
        for last in &known {
            let mut holds_all = true;
            for other in &known {
                holds_all = holds_all && git.is_ancestor(other, last)?;
            }
            if holds_all {
                return Ok(Some((last.clone(), known.clone())));
            }
        }
        Ok(None)
    }

    fn at(&mut self, url: &str, on: &str) -> Result<&mut Bare, String> {
        let key = (url.to_owned(), on.to_owned());
        if !self.0.contains_key(&key) {
            let bare = Bare::fetch(&ObjectSource {
                url: url.to_owned(),
                head_ref: on.to_owned(),
                target: Target::Commit(String::new()),
            })?;
            self.0.insert(key.clone(), bare);
        }
        self.0.get_mut(&key).ok_or_else(|| "no clone".to_owned())
    }

    /// Git in the clone, with what `works` of its ref name in it, and the commit the ref
    /// is at.
    ///
    /// # Errors
    /// The ref can't be fetched or read, or not as new as the forge shows it.
    fn tip(&mut self, works: &[&Work], landed: &Landed) -> Result<(BareGit<'_>, String), String> {
        let first = *works.first().ok_or("no landing")?;
        let bare = self.of(first)?;
        for work in works {
            // It may be gone for good, but not when nothing can be fetched.
            if bare.read(&work.merged.head).is_none()
                && bare.fetch_ref(&work.head_ref, "refs/larch/change").is_err()
            {
                bare.fetch_ref(&first.on, TIP)?;
            }
            for commit in [&work.merged.commit, &work.merged.base] {
                let _ = commit.as_ref().and_then(|commit| bare.read(commit));
            }
        }
        let read = || {
            bare.read(TIP)
                .ok_or_else(|| format!("{} can't be read", first.on))
        };
        // A commit that the clone doesn't hold is not in the branch either.
        let git = BareGit::open(bare)?;
        let holds = |tip: &str, commit: &str| git.is_ancestor(commit, tip).unwrap_or(false);
        let mut tip = read()?;
        let project = project_of(&first.merged.pr).unwrap_or_default();
        let seen = landed
            .target(project, &first.merged.branch)
            .filter(|_| first.merged.outer.is_none());
        if let Some(target) = seen
            && !holds(&tip, &target.seen)
        {
            // Fetched before another command recorded a newer look?
            bare.fetch_ref(&first.on, TIP)?;
            tip = read()?;
        }
        // Git, and the forge too, may still show the branch before a merge.
        let late = |tip: &String| {
            let mut merges = works.iter().filter_map(|work| work.merged.commit.as_ref());
            merges
                .any(|commit| bare.read(commit).is_none() || (commit != tip && holds(commit, tip)))
        };
        let missing = |tip: &str| works.iter().find(|work| !holds(tip, &work.at));
        for _ in 0..LATE_READS {
            if missing(&tip).is_none() && !late(&tip) {
                return Ok((git, tip));
            }
            std::thread::sleep(LATE_WAIT);
            bare.fetch_ref(&first.on, TIP)?;
            tip = read()?;
        }
        if let Some(work) = missing(&tip) {
            return Err(format!("git doesn't show {} at {} yet", work.on, work.at));
        }
        Ok((git, tip))
    }
}

/// The `works` whose commits can be told now, those of one ref together. Two branches
/// that are gone can have ended at one commit.
fn by_ref<'a>(works: &[&'a Work]) -> Vec<Vec<&'a Work>> {
    let mut groups: BTreeMap<(&str, &str, &str), Vec<&Work>> = BTreeMap::new();
    for work in works
        .iter()
        .filter(|work| work.unknown.is_none() && work.unread.is_none())
    {
        let gone = is_full_sha(&work.on).then_some(&*work.merged.branch);
        let group = groups.entry((&work.url, &work.on, gone.unwrap_or_default()));
        let group = group.or_default();
        group.push(work);
    }
    groups.into_values().collect()
}

/// Each PR that couldn't be recorded, with why its commits can't be fetched now.
type Failed<'a> = Vec<(&'a str, String)>;

/// Record `works` in `landed`, those of one ref together, which stays as it was
/// where that fails. Gives a line for what differs from its record.
fn add<'a>(
    landed: &mut Landed,
    places: &mut Places,
    works: &[&'a Work],
) -> (Vec<String>, Failed<'a>) {
    let mut changed = Vec::new();
    let mut failed = Vec::new();
    for work in works {
        if let Some(why) = &work.unread {
            failed.push((work.merged.pr.as_str(), why.clone()));
        } else if let Some(why) = &work.unknown {
            // What was read while the branch was there stands.
            let known = landed.get(&work.merged.pr).and_then(Landing::range);
            if why == GONE && known.is_some() {
                continue;
            }
            changed.extend(landed.unknown(&work.merged, why));
        }
    }
    for works in by_ref(works) {
        let mut added = landed.clone();
        let recorded = places.tip(&works, landed).and_then(|(git, tip)| {
            let merged: Vec<Merged> = works
                .iter()
                .map(|work| {
                    let mut merged = work.merged.clone();
                    merged.tip.clone_from(&tip);
                    let own = |head: &&String| git.is_ancestor(head, &merged.head).unwrap_or(false);
                    let logged = work.logged.as_ref().filter(own).cloned();
                    merged.reviewed = merged.reviewed.take().or(logged);
                    merged
                })
                .collect();
            let merged: Vec<&Merged> = merged.iter().collect();
            added.add(&git, &merged)
        });
        match recorded {
            Ok(lines) => {
                *landed = added;
                changed.extend(lines);
            }
            Err(why) => {
                let prs = works.iter().map(|work| work.merged.pr.as_str());
                failed.extend(prs.map(|pr| (pr, why.clone())));
            }
        }
    }
    (changed, failed)
}

/// What the forge shows of all that the epic landed.
pub(super) struct Look {
    pub(super) landed: Landed,
    /// A line for each thing that isn't as it was recorded.
    pub(super) changed: Vec<String>,
    /// Each PR that can't be read now, and why: its record is as it was.
    pub(super) failed: Vec<(String, String)>,
    /// The title and description of each PR that was read.
    pub(super) texts: BTreeMap<String, String>,
}

/// Read again how everything in `landed` stands, with the merged PRs that it
/// lacks of the steps of `table` that landed or were dropped: the record with
/// how sure each landing is now, and a line for each landing and for what
/// differs from `landed`. It needs no clone of the run.
///
/// # Errors
/// What can't be read now: nothing is known of the epic then.
pub(super) async fn read_again(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    landed: &Landed,
) -> Result<(Landed, Vec<String>), String> {
    let look = look(forge, run, table, landed).await?;
    if let Some((pr, why)) = look.failed.first() {
        return Err(format!("{pr} can't be read: {why}"));
    }
    let mut lines = look.changed;
    let landings = look.landed.landings.iter();
    lines.extend(landings.map(|now| shown(&look.landed, now)));
    Ok((look.landed, lines))
}

/// Look at everything in `landed`, and at the merged PRs that it lacks, as
/// [`read_again`] has them.
///
/// # Errors
/// The Git work can't be run at all.
pub(super) async fn look(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    landed: &Landed,
) -> Result<Look, String> {
    let mut works: Vec<Work> = Vec::new();
    // Nobody waits for these: one without a landing is no fault.
    let mut unowed: BTreeSet<String> = BTreeSet::new();
    let mut unread: Vec<(String, String)> = Vec::new();
    for step in &table.steps {
        for pr in &step.mr {
            let known = landed.get(pr).is_some();
            // What a step carries on is settled when it ends.
            let merged = landed::merged_prs(step).any(|merged| merged == pr);
            let ended = merged || step.state.is_finished();
            let owed = known || merged;
            if owed && unowed.remove(pr) {
                // The step that landed it has it, and no other that names it.
                works.retain(|work| work.merged.pr != *pr);
            }
            let seen = works.iter().any(|work| work.merged.pr == *pr)
                || unread.iter().any(|(other, _)| other == pr);
            if seen || !(known || ended) {
                continue;
            }
            let reviewed = reviewed_head(run, step, pr);
            let found = match work(forge, (&run.epic(), table), step, pr, reviewed).await {
                Ok(found) => found,
                Err(why) => {
                    unread.push((pr.clone(), why));
                    continue;
                }
            };
            if !owed {
                unowed.insert(pr.clone());
            }
            works.push(found);
        }
    }
    let gone = |landing: &&Landing| {
        works.iter().all(|work| work.merged.pr != landing.pr)
            && unread.iter().all(|(pr, _)| *pr != landing.pr)
    };
    let mut lines: Vec<String> = landed
        .landings
        .iter()
        .filter(gone)
        .map(|landing| format!("changed {}: no step has it", landing.pr))
        .collect();
    let (again, changed, failed) = in_git(|| {
        let (mut again, mut places) = (landed.clone(), Places::default());
        settle(&mut places, &mut works);
        at_last(&mut places, landed, &mut works);
        works.retain(|it| it.unknown.is_none() || !unowed.contains(&it.merged.pr));
        let works: Vec<&Work> = works.iter().collect();
        let (changed, failed) = add(&mut again, &mut places, &works);
        let failed: Vec<_> = failed
            .into_iter()
            .map(|(pr, why)| (pr.to_owned(), why))
            .collect();
        Ok((again, changed, failed))
    })?;
    lines.extend(changed);
    unread.extend(failed);
    let texts = works
        .into_iter()
        .map(|work| (work.merged.pr, work.merged.text));
    Ok(Look {
        landed: again,
        changed: lines,
        failed: unread,
        texts: texts.collect(),
    })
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
        read_again(forge, &run, &table, &before).await
    })?;
    let _lock = StateLock::take(&run, LANDED)?;
    if read(&run)? != before {
        return Err("a landing was recorded meanwhile: run `landed` again".to_owned());
    }
    run.write(LANDED, &again.render())?;
    Ok(Outcome::ok(lines))
}
