//! `checks red` and `checks repair` under protocol 3 (#10500): a red CI run is
//! read job by job, and one push repairs it.

use super::{
    Outcome, Run, Verb, all_file_names,
    binding::{Pace, with_forge},
    checks::{protocol_two, read_optional, whole},
    landing::patient,
    read_file, write_atomic,
};
use clap::Args;
use larch_core::{
    implement_epic::{
        ci::{self, Check},
        conflict_round::Record,
        forge::{ChangeState, Gate, RunForge},
        protocol,
        red_round::{Answers, End, Log, Look, RedRound, wanted},
        table::project_of,
    },
    read_job_faults,
};
use std::{
    collections::BTreeMap,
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
    /// `## job <group>. left: <why>`.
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
        Ok(Some(Red { target, head }))
    }
}

/// The checks of a red run, the project that its jobs run in, and its page.
struct Pipeline {
    checks: Vec<Check>,
    project: String,
    url: String,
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
        let none = || format!("the forge shows no CI of {} at {head}", self.subject());
        let read = match self.target {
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
                    } => Pipeline {
                        checks,
                        project: project
                            .unwrap_or_else(|| project_of(pr).unwrap_or_default().to_owned()),
                        url: url.unwrap_or(change.url),
                    },
                    Gate::NotYet | Gate::NoHead | Gate::Absent(_) => return Err(none()),
                }
            }
            Target::Branch(project, branch) => {
                let ask = || forge.default_ci(project, head, branch, None);
                let found = patient(pace, end, "default-branch CI", notes, ask).await?;
                let mut found = found.ok_or_else(none)?;
                found.checks.extend(found.superseded);
                Pipeline {
                    checks: found.checks,
                    project: project.to_owned(),
                    url: found.url,
                }
            }
        };
        Ok(read)
    }
}

/// Read the logs of the failed jobs that `last` hasn't read.
async fn logs(
    forge: &dyn RunForge,
    pace: &Pace,
    end: i64,
    run: &Pipeline,
    last: Option<&RedRound>,
) -> BTreeMap<String, Log> {
    let mut logs = BTreeMap::new();
    for check in wanted(last, &run.checks) {
        // The status of another service has no log here.
        let log = if check.job.parse::<u64>().is_err() {
            Log::Refused("it is no job of the forge's".to_owned())
        } else {
            let (project, job) = (run.project.as_str(), check.job.as_str());
            let what = format!("the log of job {job}");
            let ask = || forge.job_log(project, job);
            match patient(pace, end, &what, &mut Vec::new(), ask).await {
                Ok(Some(log)) => Log::Read(read_job_faults(&log)),
                Ok(None) => Log::Refused("the forge refuses it".to_owned()),
                Err(why) => Log::Refused(why),
            }
        };
        logs.insert(check.job.clone(), log);
    }
    logs
}

fn record(round: u32) -> String {
    format!("red-{round}.json")
}

fn read(dir: &Path, round: u32) -> Result<Option<RedRound>, String> {
    let name = record(round);
    let text = read_optional(&dir.join(&name))?;
    text.map(|text| RedRound::parse(&name, &text)).transpose()
}

fn save(dir: &Path, round: &RedRound) -> Result<(), String> {
    write_atomic(&dir.join(record(round.round)), &round.write()?)
}

/// The red rounds of `subject` before `round`, the oldest first.
fn earlier(dir: &Path, round: u32, subject: &str) -> Result<Vec<RedRound>, String> {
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
        found.extend(read(dir, other)?.filter(|red| red.subject == subject));
    }
    Ok(found)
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
            let logs = logs(forge, pace, end, &run, last.as_ref()).await;
            let look = Look {
                round,
                subject: &subject,
                head: red.head,
                url: &run.url,
                checks: &run.checks,
                now: pace.now(),
            };
            let earlier = earlier(dir, round, &subject)?;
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
        return Ok(Outcome::with_code(lines, OPEN));
    }
    if now.is_infra() {
        let shown = if now.url.is_empty() {
            &subject
        } else {
            &now.url
        };
        return Ok(Outcome::ok(vec![format!("infra {shown}")]));
    }
    let word = write_findings(dir, round, &short)?;
    let mut lines = vec![
        format!("{word} findings-{round}.md"),
        format!("blocking: {}   not blocking: 0", now.groups().len()),
        format!("all that was read: {file}"),
    ];
    if now.end == End::Limit {
        lines.push(format!("limit: {} without a result", now.running.len()));
    }
    Ok(Outcome::ok(lines))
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
