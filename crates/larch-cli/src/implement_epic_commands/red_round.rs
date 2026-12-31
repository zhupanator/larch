//! `checks red` and `checks repair` under protocol 3 (#10500): a red CI run is
//! read job by job, and one push repairs it.

use super::{
    Outcome, Run, Verb, all_file_names,
    binding::{Pace, with_forge},
    checks::{protocol_two, read_optional, whole},
    landing::{fetch_changed, patient},
    read_file, write_atomic,
};
use clap::Args;
use larch_core::{
    UnreadStep, WorkflowLogArchive,
    implement_epic::{
        ci::{self, Check, CheckState, Conclusion, NEEDS_FAILED, Producer},
        conflict_round::Record,
        forge::{ChangeState, Gate, RunForge},
        protocol,
        red_round::{Answers, End, Found, Log, Look, RedRound, Whole, wanted},
        table::project_of,
    },
    read_job_faults,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// How long one call asks again for what a forge doesn't give.
const READ_SECONDS: i64 = 300;
/// The exit of a call on a round that waits for jobs.
const OPEN: u8 = 3;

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

#[derive(Args)]
pub(super) struct RepairArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    pub dir: PathBuf,
    /// The red round `n`.
    #[arg(long)]
    round: String,
    /// The commit to push, or just pushed.
    #[arg(long)]
    head: String,
    /// The answer to each group: `## job <group>. fixed in <commit>`, or
    /// `## job <group>. left: <why>`. Under the first, `left: f<k>, f<l>: <why>`
    /// names the faults that are left.
    #[arg(long)]
    answers: PathBuf,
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
}

impl<'a> Red<'a> {
    /// The run of the change `pr` at `head`, which was waited for to its end or, with
    /// `waited_out`, to the wait's limit.
    pub(super) const fn waited(pr: &'a str, head: &'a str, waited_out: bool) -> Self {
        Self {
            target: Target::Change(pr),
            head,
            waited_out,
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
                let id = "below".to_owned();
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

impl Red<'_> {
    fn subject(&self) -> String {
        match self.target {
            Target::Change(pr) => pr.to_owned(),
            Target::Branch(project, branch) => format!("{project}@{branch}"),
        }
    }

    async fn look(&self, forge: &dyn RunForge, pace: &Pace, end: i64) -> Result<Pipeline, String> {
        let (notes, head) = (&mut Vec::new(), self.head);
        let mut base = None;
        let none = || format!("the forge shows no CI of {} at {head}", self.subject());
        let mut read = match self.target {
            Target::Change(pr) => {
                let change = patient(pace, end, pr, notes, || forge.read_change(pr)).await?;
                if change.state == ChangeState::Open {
                    // The list of an earlier head is history.
                    ci::head_check(head, pr, &change.head)?;
                }
                let what = format!("{pr}'s gating CI");
                match patient(pace, end, &what, notes, || forge.gating_ci(pr, head)).await? {
                    Gate::Ours {
                        checks,
                        url,
                        project,
                        ..
                    } => {
                        base = Some((project_of(pr).unwrap_or_default(), change.base));
                        let own = || project_of(pr).unwrap_or_default().to_owned();
                        let project = project.unwrap_or_else(own);
                        Pipeline::new(checks, project, url.unwrap_or(change.url))
                    }
                    Gate::NotYet | Gate::NoHead | Gate::Absent(_) => return Err(none()),
                }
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

fn record(round: u32) -> String {
    format!("red-{round}.json")
}

pub(super) fn read(dir: &Path, round: u32) -> Result<Option<RedRound>, String> {
    let name = record(round);
    let text = read_optional(&dir.join(&name))?;
    text.map(|text| RedRound::parse(&name, &text)).transpose()
}

fn save(dir: &Path, round: &RedRound) -> Result<(), String> {
    write_atomic(&dir.join(record(round.round)), &round.write()?)
}

/// The red rounds before `round` that tell of `subject` at `head`, the oldest first.
fn earlier(dir: &Path, round: u32, subject: &str, head: &str) -> Result<Vec<RedRound>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut rounds: Vec<u32> = names
        .iter()
        .filter_map(|name| {
            name.strip_prefix("red-")?
                .strip_suffix(".json")?
                .parse()
                .ok()
        })
        .filter(|other| *other < round)
        .collect();
    rounds.sort_unstable();
    let mut found = Vec::new();
    for other in rounds {
        found.extend(read(dir, other)?);
    }
    Ok(RedRound::history(found, subject, head))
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

/// The round of the red run of `subject` at `head` with the jobs `failed`, each its id
/// and its page, where one has it.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn round_of(
    dir: &Path,
    (subject, head): (&str, &str),
    failed: &[(String, String)],
) -> Result<Option<u32>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for name in names {
        let round = name.strip_prefix("red-");
        let round = round.and_then(|name| name.strip_suffix(".json")?.parse().ok());
        if let Some(round) = round
            && let Some(red) = read(dir, round)?
            && red.subject == subject
            && red.head == head
            && (red.end == End::Open || red.has(failed))
        {
            return Ok(Some(round));
        }
    }
    Ok(None)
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
    let subject = red.subject();
    let last = read(dir, round)?;
    if let Some(last) = &last {
        last.is_of(&subject, red.head)?;
    }
    let now = match last {
        Some(last) if last.end != End::Open => last,
        last => {
            let end = pace.now() + READ_SECONDS;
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
            let earlier = earlier(dir, round, &subject, red.head)?;
            let now = RedRound::read(&look, &logs, last.as_ref(), &earlier)?;
            save(dir, &now)?;
            now
        }
    };
    let file = format!("red-{round}.md");
    write_atomic(&dir.join(&file), &now.full())?;
    let short = now.short(&file);
    if now.end == End::Open {
        let mut lines = vec![format!(
            "open: {} still to end, so no push repairs round {round} yet",
            now.running.len()
        )];
        lines.extend(short.lines().map(str::to_owned));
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
        format!("{word} findings-{round}.md"),
        format!("blocking: {}   not blocking: 0", now.groups().len()),
        format!("all that was read: {file}"),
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

/// `checks repair`: take a commit as the one push that repairs a red round, or say
/// why it can't be.
pub(super) fn repair(args: &RepairArgs) -> Verb {
    let round = whole(&args.round, "--round")?;
    let (run, _) = protocol_two(&args.dir)?;
    if !protocol::reads_every_fault(run.protocol()?) {
        return Err("`checks repair` is protocol 3's".to_owned());
    }
    ci::full_sha(&args.head)?;
    let answers = Answers::parse(&read_file(&args.answers)?)?;
    let mut red =
        read(&args.dir, round)?.ok_or_else(|| format!("round {round} has no {}", record(round)))?;
    let pushed = is_repaired_by_another(&red, &args.head) && moved(&run, &red)?;
    red.take_repair(&args.head, &answers, pushed)?;
    save(&args.dir, &red)?;
    Ok(Outcome::ok(vec![format!("repair {round} {}", args.head)]))
}

fn is_repaired_by_another(red: &RedRound, head: &str) -> bool {
    let known = red.repair.as_ref();
    known.is_some_and(|known| !known.head.eq_ignore_ascii_case(head))
}

/// Whether the PR of `red` has left the head that was red. The repair of a default
/// branch is pushed to a PR of its own, which the round doesn't know.
fn moved(run: &Run, red: &RedRound) -> Result<bool, String> {
    if red.subject.contains('@') {
        return Ok(false);
    }
    with_forge(&run.epic(), async |forge, _| {
        let change = forge.read_change(&red.subject).await;
        let change = change.map_err(|error| error.to_string())?;
        Ok(!change.head.eq_ignore_ascii_case(&red.head))
    })
}
