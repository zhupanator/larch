//! `checks red` under protocol 3 (#10500): a red CI run is read job by job, and the
//! answer to the review's request says what one push repairs.

use super::{
    Outcome, Run, Verb, all_file_names,
    binding::Pace,
    checks::read_optional,
    landing::{fetch_changed, patient},
    round_files, write_atomic,
};
use clap::Args;
use larch_core::{
    UnreadStep, WorkflowLogArchive,
    implement_epic::{
        ci::{self, Check, CheckState, Conclusion, NEEDS_FAILED, Producer},
        conflict_round::Record,
        forge::{ChangeRequest, ChangeState, Gate, RunForge},
        red_round::{End, Found, Log, Look, RedRound, Whole, name_of, wanted},
        table::project_of,
    },
    read_job_faults,
    review_engine::{left::Cause, repairs::Repairs, subject::Revision},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// How long one call asks again for what a forge doesn't give.
pub(super) const READ_SECONDS: i64 = 300;
/// The id of the check that stands for child pipelines that can't be read.
const BELOW: &str = "below";
/// The exit of a call on a round that waits for jobs.
pub(super) const OPEN: u8 = 3;

/// The red run that a round is of.
#[derive(Args)]
pub(super) struct TargetArgs {
    /// Protocol 3: the PR whose CI is red, at `--head`.
    #[arg(long, requires = "head", conflicts_with = "project")]
    pr: Option<String>,
    /// Protocol 3: the project whose `--branch` is red at `--head`.
    #[arg(long, requires_all = ["head", "branch"])]
    project: Option<String>,
    #[arg(long, requires = "project")]
    branch: Option<String>,
    /// Protocol 3: the commit that is red.
    #[arg(long)]
    head: Option<String>,
}

enum Target<'a> {
    Change(&'a str),
    Branch(&'a str, &'a str),
}

/// What a red run is read from.
pub(super) struct Red<'a> {
    target: Target<'a>,
    head: &'a str,
    /// A wait for the run has reached its limit already.
    waited_out: bool,
    /// The change may stand at a later head by now.
    replaced: bool,
}

impl<'a> Red<'a> {
    /// The run of the change `pr` at `head`, which was waited for to its end or, with
    /// `waited_out`, to the wait's limit.
    pub(super) const fn waited(pr: &'a str, head: &'a str, waited_out: bool) -> Self {
        Self {
            target: Target::Change(pr),
            head,
            waited_out,
            replaced: false,
        }
    }
}

impl TargetArgs {
    /// The run that they name, `None` where they name none.
    pub(super) fn red(&self) -> Result<Option<Red<'_>>, String> {
        let target = match (&self.pr, &self.project, &self.branch) {
            (Some(pr), ..) => Target::Change(pr),
            (_, Some(project), Some(branch)) => Target::Branch(project, branch),
            _ => return Ok(None),
        };
        let head = self.head.as_deref().unwrap_or_default();
        ci::full_sha(head)?;
        Ok(Some(Red {
            target,
            head,
            waited_out: false,
            replaced: false,
        }))
    }
}

/// The checks of a red run, the project that its jobs run in, and its page.
struct Pipeline {
    checks: Vec<Check>,
    project: String,
    url: String,
    /// The jobs whose log isn't to be asked for, each with the reason.
    without_log: BTreeMap<String, String>,
    fetch_changed: bool,
}

impl Pipeline {
    const fn new(checks: Vec<Check>, project: String, url: String) -> Self {
        Self {
            checks,
            project,
            url,
            without_log: BTreeMap::new(),
            fetch_changed: false,
        }
    }

    /// Add the jobs of the pipelines below the run's own. The bridge to one of them
    /// only tells of their failure.
    async fn below(&mut self, forge: &dyn RunForge, pace: &Pace, end: i64) {
        let what = "the pipelines below the run's own";
        let ask = || forge.checks_below(&self.project, &self.url);
        let found = match patient(pace, end, what, &mut Vec::new(), ask).await {
            Ok(found) => found,
            // What can't be read makes no run red that shows no failed job.
            Err(_) if !self.checks.iter().any(Check::failed) => return,
            Err(why) => {
                let id = BELOW.to_owned();
                self.checks.push(Check {
                    job: id.clone(),
                    workflow: String::new(),
                    name: "child-pipelines".to_owned(),
                    state: CheckState::Done(Conclusion::Failure),
                    required: true,
                    started: None,
                    completed: None,
                    url: self.url.clone(),
                    infra: None,
                    cause: None,
                    producer: Producer::Unknown,
                    optional: ci::Optional::No,
                });
                self.without_log.insert(id, why);
                return;
            }
        };
        let mut told = BTreeSet::new();
        for below in found {
            if let Some(checks) = below.checks {
                if checks.iter().any(Check::failed) {
                    told.insert(below.bridge);
                }
                self.checks.extend(checks);
            } else {
                let why = "its pipeline is another project's, and the logs of that one stay there";
                self.without_log.insert(below.bridge, why.to_owned());
            }
        }
        for check in &mut self.checks {
            if check.failed() && told.contains(&check.job) {
                check.infra = Some(NEEDS_FAILED.to_owned());
            }
        }
    }
}

/// The run of `pr` at `head` without the pipelines below it, `None` where the forge
/// shows none. A head that a push replaced has its run still.
async fn change_run(
    forge: &dyn RunForge,
    (pace, end): (&Pace, i64),
    (pr, head): (&str, &str),
    change: &ChangeRequest,
) -> Result<Option<Pipeline>, String> {
    let notes = &mut Vec::new();
    let own = project_of(pr).unwrap_or_default();
    let what = format!("{pr}'s gating CI");
    let gate = patient(pace, end, &what, notes, || forge.earlier_ci(pr, head)).await?;
    if let Gate::Ours {
        checks,
        url,
        project,
        ..
    } = gate
    {
        let project = project.unwrap_or_else(|| own.to_owned());
        let url = url.unwrap_or_else(|| change.url.clone());
        return Ok(Some(Pipeline::new(checks, project, url)));
    }
    Ok(None)
}

impl Red<'_> {
    fn subject(&self) -> String {
        match self.target {
            Target::Change(pr) => pr.to_owned(),
            Target::Branch(project, branch) => format!("{project}@{branch}"),
        }
    }

    /// Whether the forge shows no failed job here any more, as once a rerun began.
    ///
    /// # Errors
    /// A run that can't be read.
    pub(super) async fn is_gone(&self, forge: &dyn RunForge, pace: &Pace) -> Result<bool, String> {
        let now = self.look(forge, pace, pace.now() + READ_SECONDS).await?;
        Ok(!now.checks.iter().any(Check::failed))
    }

    async fn look(&self, forge: &dyn RunForge, pace: &Pace, end: i64) -> Result<Pipeline, String> {
        let (notes, head) = (&mut Vec::new(), self.head);
        let mut base = None;
        let none = || format!("the forge shows no CI of {} at {head}", self.subject());
        let mut read = match self.target {
            Target::Change(pr) => {
                let change = patient(pace, end, pr, notes, || forge.read_change(pr)).await?;
                if change.state == ChangeState::Open && !self.replaced {
                    // The list of an earlier head is history.
                    ci::head_check(head, pr, &change.head)?;
                }
                let run = change_run(forge, (pace, end), (pr, head), &change).await?;
                base = Some((project_of(pr).unwrap_or_default(), change.base));
                run.ok_or_else(none)?
            }
            Target::Branch(project, branch) => {
                let ask = || forge.settings(project);
                let own = patient(pace, end, project, notes, ask)
                    .await?
                    .default_branch;
                if own != branch {
                    return Err(format!("{project}'s default branch is {own}, not {branch}"));
                }
                let ask = || forge.red_default_ci(project, head, branch);
                let found = patient(pace, end, "default-branch CI", notes, ask).await?;
                let mut found = found.ok_or_else(none)?;
                found.checks.extend(found.superseded);
                Pipeline::new(found.checks, project.to_owned(), found.url)
            }
        };
        read.below(forge, pace, end).await;
        if let Some((own, base)) = base {
            read.fetch_changed = fetch_changed(forge, own, &base, head, &read.checks).await;
        }
        Ok(read)
    }
}

/// Write the whole output of each of `parts`, which `job`'s log has and larch doesn't
/// read in full, to a file in `dir`. One that can't be written is a gap of the round.
fn keep_outputs(dir: &Path, round: u32, job: u64, parts: &[UnreadStep]) -> Vec<Whole> {
    let keep = |(number, part): (usize, &UnreadStep)| {
        let name = format!("red-{round}-{job}-{number}.log");
        // The limit of the download itself.
        match part.keep(&dir.join(&name), dir, WorkflowLogArchive::MAX_BYTES) {
            Ok(kept) => Whole::File { name, kept },
            Err(error) => {
                // The round is posted, and the reason may name a local path.
                eprintln!("{name} could not be written: {error}");
                Whole::Lost
            }
        }
    };
    (1..).zip(parts).map(keep).collect()
}

/// The files of `round` that are not in `dir` any more, each with the log's address.
fn gone(dir: &Path, round: &RedRound) -> Vec<String> {
    let mut lines = Vec::new();
    for job in round.logged() {
        for part in &job.unread {
            if let Some(Whole::File { name, .. }) = &part.whole
                && !dir.join(name).is_file()
            {
                lines.push(format!(
                    "gone: {name}, so read all of the log at {}",
                    job.url
                ));
            }
        }
    }
    lines
}

/// Read the logs of the failed jobs that `last` hasn't read, each with the job's steps.
/// What isn't read in full is kept whole in `dir`.
async fn logs(
    forge: &dyn RunForge,
    pace: &Pace,
    end: i64,
    (dir, round): (&Path, u32),
    run: &Pipeline,
    last: Option<&RedRound>,
) -> BTreeMap<String, Found> {
    let mut logs = BTreeMap::new();
    for check in wanted(last, &run.checks) {
        let (project, job) = (run.project.as_str(), check.job.as_str());
        let none = |why: &str| Found {
            log: Log::Refused(why.to_owned()),
            whole: Vec::new(),
            steps: Vec::new(),
        };
        let found = if let Some(why) = run.without_log.get(job) {
            none(why)
        } else if let Ok(id) = job.parse::<u64>() {
            let what = format!("the log of job {job}");
            let ask = || forge.job_log(project, job);
            let mut whole = Vec::new();
            let log = match patient(pace, end, &what, &mut Vec::new(), ask).await {
                Ok(Some(log)) => {
                    let found = read_job_faults(&log);
                    whole = keep_outputs(dir, round, id, &found.unread);
                    Log::Read(found)
                }
                Ok(None) => Log::Refused("the forge refuses it".to_owned()),
                Err(why) => Log::Refused(why),
            };
            // Without them the round says that it doesn't know what never ran.
            let steps = forge.job_steps(project, job).await.unwrap_or_default();
            Found { log, whole, steps }
        } else {
            // The status of another service has no log here.
            none("it is no job of the forge's")
        };
        logs.insert(check.job.clone(), found);
    }
    logs
}

/// The file with all that `round` read.
pub(super) fn full_file(round: u32) -> String {
    format!("red-{round}.md")
}

fn record(round: u32) -> String {
    format!("red-{round}.json")
}

pub(super) fn read(dir: &Path, round: u32) -> Result<Option<RedRound>, String> {
    let name = record(round);
    let text = read_optional(&dir.join(&name))?;
    text.map(|text| RedRound::parse(&name, &text)).transpose()
}

pub(super) fn save(dir: &Path, round: &RedRound) -> Result<(), String> {
    write_atomic(&dir.join(record(round.round)), &round.write()?)
}

/// Every red round in `dir`, the oldest first.
fn all(dir: &Path) -> Result<Vec<RedRound>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut rounds: Vec<u32> = names
        .iter()
        .filter_map(|name| {
            name.strip_prefix("red-")?
                .strip_suffix(".json")?
                .parse()
                .ok()
        })
        .collect();
    rounds.sort_unstable();
    let mut found = Vec::new();
    for other in rounds {
        found.extend(read(dir, other)?);
    }
    Ok(found)
}

/// The red rounds before `round` that tell of `subject` at `head`, the oldest first.
fn earlier(dir: &Path, round: u32, subject: &str, head: &str) -> Result<Vec<RedRound>, String> {
    let mut found = all(dir)?;
    found.retain(|other| other.round < round);
    Ok(RedRound::history(found, subject, head))
}

/// Take the red `head` of `subject` as the repair of each round before `round` that no
/// answer named one for: a red before the review asked anything has none, and neither
/// has that of the default branch, which `subject` repairs.
fn went_on(dir: &Path, round: u32, subject: &str, head: &str) -> Result<(), String> {
    let branch = project_of(subject).map(|project| format!("{project}@"));
    for mut red in all(dir)? {
        let own = red.subject == subject
            || (branch.as_ref()).is_some_and(|branch| red.subject.starts_with(branch));
        if own && red.round < round && red.went_on(head) {
            save(dir, &red)?;
        }
    }
    Ok(())
}

/// Write the round's findings, in place of the ones that a landing's record made of
/// its output alone.
fn write_findings(dir: &Path, round: u32, short: &str) -> Result<&'static str, String> {
    let name = format!("findings-{round}.md");
    let path = dir.join(&name);
    let Some(there) = read_optional(&path)? else {
        write_atomic(&path, short)?;
        return Ok("wrote");
    };
    let landing = Record::parse(&there).filter(|record| record.target.is_none());
    let text = landing.as_ref().map_or_else(String::new, Record::render) + short;
    if there == text {
        return Ok("kept");
    }
    let by_landing = there.contains("\n## 1. blocking: the job ");
    if landing.is_none() || !by_landing {
        return Err(format!("{name} is there with other text"));
    }
    write_atomic(&path, &text)?;
    Ok("wrote")
}

/// The PRs' heads whose CI a rerun turned green, each with the last red round before.
const PASSED: &str = "passed-ci";

/// Keep that the CI of `subject` is green at `head`: what failed there before is no
/// fault to repair any more.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep_passed(dir: &Path, subject: &str, head: &str) -> Result<(), String> {
    let before = earlier(dir, u32::MAX, subject, head)?;
    let last = (before.iter()).rfind(|red| red.is_of(subject, head).is_ok());
    let Some(last) = last else {
        return Ok(());
    };
    let line = format!("{} {subject} {head}\n", last.round);
    let kept = read_optional(&dir.join(PASSED))?.unwrap_or_default();
    if kept.contains(&line) {
        return Ok(());
    }
    write_atomic(&dir.join(PASSED), &(kept + &line))
}

/// Whether the CI of `red`'s head was green after it.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn has_passed(dir: &Path, red: &RedRound) -> Result<bool, String> {
    let had = read_optional(&dir.join(PASSED))?.unwrap_or_default();
    let of = format!(" {} {}", red.subject, red.head);
    let mut rounds = had.lines().filter_map(|line| line.strip_suffix(&of));
    Ok(rounds.any(|round| round.parse().is_ok_and(|last: u32| red.round <= last)))
}

/// The newest round at the head of `red` where it is of the run that the forge shows now.
/// One before a green run isn't, nor is one that ended and has other failed jobs or one
/// that runs again. In place of a round, why CI has to be asked again first: the forge
/// shows no failure any more, or not enough to tell.
///
/// # Errors
/// Names a record or a run that can't be read.
async fn round_of(
    (forge, pace): (&dyn RunForge, &Pace),
    dir: &Path,
    red: &Red<'_>,
    end: i64,
) -> Result<Result<Option<u32>, String>, String> {
    let subject = red.subject();
    let known = all(dir)?.into_iter().rev();
    let newest = { known }.find(|it| it.is_of(&subject, red.head).is_ok());
    let Some(round) = newest else {
        return Ok(Ok(None));
    };
    if has_passed(dir, &round)? {
        return Ok(Ok(None));
    }
    if round.end != End::Open {
        let now = red.look(forge, pace, end).await?;
        if !now.checks.iter().any(Check::failed) {
            return Ok(Err(format!(
                "the forge shows no failed job of {subject} at {} any more, so its CI is to be asked again",
                red.head
            )));
        }
        let runs = round.end == End::All && now.checks.iter().any(Check::running);
        if runs || !round.is_of_run(&now.checks) {
            // A round that knows less than this one must not take its place.
            return Ok(match now.without_log.get(BELOW) {
                Some(why) => Err(format!(
                    "nobody can tell whether red round {} is of this run: {why}",
                    round.round
                )),
                None => Ok(None),
            });
        }
    }
    Ok(Ok(Some(round.round)))
}

/// The round in which the repair in `dir` reads the red run `red`: [`round_of`], or the
/// next one. Only one call at a time may be between this and the round's record.
///
/// # Errors
/// As [`round_of`], and why CI has to be asked again first.
pub(super) async fn round_for(
    at: (&dyn RunForge, &Pace),
    dir: &Path,
    red: &Red<'_>,
    end: i64,
) -> Result<u32, String> {
    let next = all(dir)?.last().map_or(1, |last| last.round + 1);
    Ok(round_of(at, dir, red, end).await??.unwrap_or(next))
}

/// `checks red` under protocol 3: read what the run at the head shows now, keep it
/// as `red-<n>.json` and `red-<n>.md`, and write the round's findings once no job
/// can fail any more.
pub(super) async fn red(
    forge: &dyn RunForge,
    pace: &Pace,
    dir: &Path,
    round: u32,
    red: &Red<'_>,
) -> Verb {
    red_until(forge, pace, dir, round, red, pace.now() + READ_SECONDS).await
}

/// [`red`], which asks for what the forge doesn't give until `end`.
pub(super) async fn red_until(
    forge: &dyn RunForge,
    pace: &Pace,
    dir: &Path,
    round: u32,
    red: &Red<'_>,
    end: i64,
) -> Verb {
    let subject = red.subject();
    let last = read(dir, round)?;
    if let Some(last) = &last {
        last.is_of(&subject, red.head)?;
    }
    let now = match last {
        Some(last) if last.end != End::Open => last,
        last => {
            let run = red.look(forge, pace, end).await?;
            let logs = logs(forge, pace, end, (dir, round), &run, last.as_ref()).await;
            let look = Look {
                round,
                subject: &subject,
                head: red.head,
                url: &run.url,
                checks: &run.checks,
                fetch_changed: run.fetch_changed,
                waited_out: red.waited_out,
                now: pace.now(),
            };
            if !red.replaced {
                went_on(dir, round, &subject, red.head)?;
            }
            let earlier = earlier(dir, round, &subject, red.head)?;
            let now = RedRound::read(&look, &logs, last.as_ref(), &earlier)?;
            save(dir, &now)?;
            now
        }
    };
    let file = full_file(round);
    write_atomic(&dir.join(&file), &now.full())?;
    // A caller works elsewhere: what is printed for it names whole paths.
    let whole = |name: &str| dir.join(name).display().to_string();
    let short = now.short(&file);
    if now.end == End::Open {
        let mut lines = vec![format!(
            "open: {} still to end, so no push repairs round {round} yet",
            now.running.len()
        )];
        let parts = now.logged().flat_map(|job| &job.unread);
        let pointers: Vec<_> = parts
            .filter_map(|part| match &part.whole {
                Some(Whole::File { name, kept }) => {
                    Some([name, &whole(name)].map(|file| format!("- {}", kept.pointer(file))))
                }
                _ => None,
            })
            .collect();
        // Larch's own line alone: what a log says stays as it is.
        lines.extend(now.short(&whole(&file)).lines().map(|line| {
            let own = pointers.iter().find(|[name, _]| name == line);
            own.map_or(line, |[_, path]| path).to_owned()
        }));
        lines.extend(gone(dir, &now));
        return Ok(Outcome::with_code(lines, OPEN));
    }
    if now.is_infra() {
        let shown = if now.url.is_empty() {
            &subject
        } else {
            &now.url
        };
        let mut lines = vec![format!("infra {shown}")];
        lines.extend(incomplete(&now));
        lines.extend(gone(dir, &now));
        return Ok(Outcome::ok(lines));
    }
    let word = write_findings(dir, round, &short)?;
    let mut lines = vec![
        format!("{word} {}", whole(&format!("findings-{round}.md"))),
        format!("blocking: {}   not blocking: 0", now.groups().len()),
        format!("all that was read: {}", whole(&file)),
    ];
    lines.extend(incomplete(&now));
    if now.end == End::Limit {
        lines.push(format!("limit: {} without a result", now.running.len()));
    }
    lines.extend(gone(dir, &now));
    Ok(Outcome::ok(lines))
}

/// Says that `round` has failed jobs whose log isn't read in full.
fn incomplete(round: &RedRound) -> Option<String> {
    let unread = round.unread();
    (unread > 0).then(|| format!("not complete: {unread} not read in full"))
}

/// The red rounds that the requests behind `repairs` told of, each with the answer to
/// its jobs. The PRs stood at `before`, and the repairs are pushed from there.
///
/// # Errors
/// A part that is left and names no fault of its job, and a record that can't be read.
pub(super) fn answered(
    dir: &Path,
    before: &[Revision],
    repairs: &Repairs,
) -> Result<Vec<RedRound>, String> {
    let mut rounds = Vec::new();
    for (was, now) in before.iter().zip(&repairs.revisions) {
        for mut red in all(dir)? {
            if red.end != End::Open && red.is_of(was.of.as_str(), was.head.as_str()).is_ok() {
                red.repair_at(now.head.as_str());
                rounds.push((red, false));
            }
        }
    }
    for (due, answer) in repairs.due.iter().zip(&repairs.answers) {
        if !matches!(due.cause, Cause::Job(_)) {
            continue;
        }
        let mut told: Vec<&mut RedRound> = Vec::new();
        for (red, asked) in &mut rounds {
            if due.failure.contains(&format!("`{}`", full_file(red.round))) {
                *asked = true;
                told.push(red);
            }
        }
        RedRound::answer(&mut told, &due.cause, answer)?;
    }
    Ok(rounds
        .into_iter()
        .filter_map(|(red, asked)| asked.then_some(red))
        .collect())
}

/// [`round_of`], or a new one. In place of it, why CI has to be asked again first.
///
/// # Errors
/// As [`round_of`], and a record that can't be written.
pub(super) async fn reserved(
    at: (&dyn RunForge, &Pace),
    (run, step): (&Run, &str),
    red: &Red<'_>,
) -> Result<Result<u32, String>, String> {
    match round_of(at, &run.step_dir(step)?, red, at.1.now() + READ_SECONDS).await? {
        Ok(Some(round)) => Ok(Ok(round)),
        Ok(None) => round_files::reserve_kept(run, step, None, &[], |_| Ok(())).map(Ok),
        Err(why) => Ok(Err(why)),
    }
}

/// Whether one of `checks` of `pr` at `head` failed, and not for the infrastructure alone
/// where the change can't have made that.
///
/// # Errors
/// A change that can't be read.
pub(super) async fn has_own_failure(
    forge: &dyn RunForge,
    (pr, head): (&str, &str),
    checks: &[Check],
) -> Result<bool, String> {
    if ci::is_all_infra(checks) && checks.iter().any(Check::failed) {
        let change = forge.read_change(pr).await;
        let base = change.map_err(|error| error.to_string())?.base;
        let own = project_of(pr).unwrap_or_default();
        return Ok(fetch_changed(forge, own, &base, head, checks).await);
    }
    Ok(checks.iter().any(Check::failed))
}

/// Read the red run of `pr` at `head`, which a repair replaces, to its end, whether or
/// not anyone looked at it before. What became of the jobs that a push may have come too
/// early for is returned.
///
/// # Errors
/// A run that has jobs still to end, naming them, and one that can't be read.
pub(super) async fn ended(
    (forge, pace): (&dyn RunForge, &Pace),
    (run, step): (&Run, &str),
    (pr, head): (&str, &str),
) -> Result<Option<String>, String> {
    let end = pace.now() + READ_SECONDS;
    let change = patient(pace, end, pr, &mut Vec::new(), || forge.read_change(pr)).await?;
    let replaced = !change.head.eq_ignore_ascii_case(head);
    let waits = |names: &str| {
        let first = if replaced {
            "the push came too early: answer again once they have ended"
        } else {
            "push nothing, and answer once they have ended"
        };
        Err(format!(
            "{pr} at {head} has jobs still to end, {names}: {first}"
        ))
    };
    let dir = run.step_dir(step)?;
    let known = all(&dir)?.into_iter().rev();
    let known = known
        .filter(|it| it.end == End::Open)
        .find(|it| it.is_of(pr, head).is_ok());
    let now = change_run(forge, (pace, end), (pr, head), &change).await?;
    let checks = now.map_or_else(Vec::new, |it| it.checks);
    if !has_own_failure(forge, (pr, head), &checks).await? {
        // For a while the forge may not tell whose CI it shows, or show no job yet.
        let has_ended = |name: &str| {
            let own = checks.iter().find(|it| name_of(it) == name);
            own.is_some_and(|it| !it.running())
        };
        return match known.filter(|it| it.is_waited(pace.now())) {
            Some(open) if !open.running.iter().all(|it| has_ended(&it.name)) => {
                waits(&open.still_to_end())
            }
            _ => Ok(None),
        };
    }
    let running = checks.iter().filter(|it| it.running());
    let mut unseen: BTreeSet<String> = running.map(name_of).collect();
    let of = Red {
        replaced,
        ..Red::waited(pr, head, false)
    };
    let round = reserved((forge, pace), (run, step), &of).await??;
    red(forge, pace, &dir, round, &of).await?;
    let mut now = read(&dir, round)?.ok_or_else(|| format!("red round {round} is gone"))?;
    if replaced {
        let known = known.into_iter().flat_map(|it| it.running);
        unseen.extend(known.map(|it| it.name));
        if !unseen.is_subset(&now.early) {
            now.early.append(&mut unseen);
            save(&dir, &now)?;
        }
    }
    if now.end == End::Open {
        return waits(&now.still_to_end());
    }
    Ok(now.told_early())
}
