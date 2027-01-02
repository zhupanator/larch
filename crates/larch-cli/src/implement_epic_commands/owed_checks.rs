//! The default branch's CI that each landed commit is owed (#9792): `post-merge`
//! over several calls and sessions, and what its result still asks for.
//!
//! That a check is owed stands in the landed step's note
//! ([`larch_core::implement_epic::owed_check`]). How far it is stands in one
//! file for each commit in the loop's directory, which every session of the
//! epic on this machine shares. A lock beside that file, with the identity of
//! its process, lets one check of a commit run at a time.

use super::{
    FoundArgs, Outcome, PostMergeArgs, Run, Verb,
    binding::{Pace, with_forge},
    checkpoint::marked_by_run,
    finding, ledger,
    locks::{self, started},
    recording::StateLock,
    recovering::{just_broken, loop_of},
    steps::log_anomaly,
    write_atomic,
};
use larch_core::{
    hex_lower,
    implement_epic::{
        ci,
        forge::RunForge,
        found::FoundKind,
        handback::{Verdict, v2::parse_owner_v2},
        last_line,
        owed_check::{self, OwedCheck, Standing},
        settings::limits,
        table::{StateTable, project_of},
    },
    read_optional_text,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// What a `post-merge` result asks for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Ends {
    /// Nothing more.
    Clear,
    /// An anomaly: a red of the infrastructure alone, its retries spent.
    Infrastructure,
    /// An anomaly: the result can't be known.
    Unknown,
    /// A red the session judges, and files as a bug when it is the code's.
    Judged,
}

/// A check's result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Settled {
    pub lines: Vec<String>,
    pub ends: Ends,
}

impl Settled {
    pub(super) const fn clear(lines: Vec<String>) -> Self {
        Self {
            lines,
            ends: Ends::Clear,
        }
    }

    pub(super) fn unknown(why: &str) -> Self {
        Self {
            lines: vec![ci::unknown_line(why)],
            ends: Ends::Unknown,
        }
    }
}

/// How far the check of one commit is.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Progress {
    project: String,
    commit: String,
    /// When the first wait began, in Unix seconds: the limit counts from it.
    pub since: Option<i64>,
    /// A wait reached the limit without a result.
    spent: bool,
    /// The calls past the limit that could not read the forge.
    pub missed: u32,
    /// The forge showed CI of the commit once.
    pub seen: bool,
    /// The check's own retries, by label.
    pub own: BTreeMap<String, u32>,
    /// The latest retry of each job.
    pub jobs: Vec<super::landing::RetriedJob>,
    /// The pipeline followed after a retry.
    pub followed: Option<String>,
    settled: Option<Settled>,
    /// The title of the bug, kept before it is filed: a filing whose outcome
    /// was lost is found again by it.
    title: Option<String>,
    /// The run whose anomalies have, or were about to get, the check's.
    anomaly: Option<PathBuf>,
    /// What the red was reported as.
    reported: Option<String>,
}

/// Have the check of `commit` of `project` red with `lines`, which the session judges.
#[cfg(test)]
pub(super) fn keep_red(run: &Run, (project, commit): (&str, &str), lines: &[&str]) {
    let place = Place::of(run, project, commit);
    let mut progress = place.read().expect("the check");
    progress.settled = Some(Settled {
        lines: lines.iter().map(|&line| line.to_owned()).collect(),
        ends: Ends::Judged,
    });
    place.keep(&progress).expect("kept");
}

/// Saves the [`Progress`] of a wait under way.
pub(super) type Keep<'a> = &'a (dyn Fn(&Progress) -> Result<(), String> + Sync);

/// The directory of the checks' files, in the loop's or the run's own.
const CHECKS: &str = "post-merge";
/// In [`CHECKS`], once a checkpoint wrote the checks that sessions of a larch
/// without this record left ([`adopt_older`]) to the epic.
const ADOPTED: &str = "older-adopted";
/// In [`CHECKS`], once the anomaly of those that can't be told is logged.
const DOUBTED: &str = "older-doubted";
/// Between two looks at the check another process makes.
const HOLDER_POLL_SECONDS: u64 = 5;

fn checks_dir(run: &Run) -> PathBuf {
    loop_of(run).unwrap_or_else(|| run.dir.clone()).join(CHECKS)
}

/// One commit's file, and its lock.
struct Place<'a> {
    file: PathBuf,
    at: (&'a str, &'a str),
}

/// The lock of a commit's check, until dropped.
struct Hold {
    path: PathBuf,
    line: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        locks::unlock(&self.path, &self.line);
    }
}

impl<'a> Place<'a> {
    fn of(run: &Run, project: &'a str, commit: &'a str) -> Self {
        // Projects that share these digits share the file, which costs a check made again.
        let mut name = hex_lower(&Sha256::digest(project.as_bytes()));
        name.truncate(8);
        let name = format!("{}-{name}.json", commit.to_ascii_lowercase());
        Self {
            file: checks_dir(run).join(name),
            at: (project, commit),
        }
    }

    /// The check's progress. The record of another commit, or one that names none,
    /// says nothing of this one: its check begins.
    fn read(&self) -> Result<Progress, String> {
        let (project, commit) = self.at;
        let had: Option<Progress> = read_optional_text(&self.file)?
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| format!("{}: {error}", self.file.display()))?;
        let own =
            had.filter(|had| had.project == project && had.commit.eq_ignore_ascii_case(commit));
        Ok(own.unwrap_or_else(|| Progress {
            project: project.to_owned(),
            commit: commit.to_owned(),
            ..Progress::default()
        }))
    }

    fn keep(&self, progress: &Progress) -> Result<(), String> {
        let text = serde_json::to_string(progress).map_err(|error| error.to_string())?;
        write_atomic(&self.file, &(text + "\n"))
    }

    fn lock(&self) -> PathBuf {
        self.file.with_extension("lock")
    }

    /// Whether a live process checks the commit.
    fn is_held(&self) -> bool {
        fs::read_to_string(self.lock()).is_ok_and(|line| locks::held(&line))
    }

    /// Take the commit's lock, waiting while a live process has it, no longer
    /// than a whole check takes. `None` when it had it all that time.
    async fn hold(&self, pace: &Pace) -> Result<Option<Hold>, String> {
        let dir = self.file.parent().unwrap_or(&self.file);
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let pid = std::process::id();
        let mark = uuid::Uuid::new_v4().simple();
        let line = started(pid, &format!("{pid} post-merge {} {mark}", self.at.1));
        let path = self.lock();
        let end = pace.now() + i64::try_from(limits::POST_MERGE_SECONDS).unwrap_or(i64::MAX);
        while !locks::try_lock(&path, &line)? {
            if pace.now() >= end {
                return Ok(None);
            }
            pace.sleep(HOLDER_POLL_SECONDS).await;
        }
        Ok(Some(Hold { path, line }))
    }
}

/// `post-merge`: give the recorded result of the commit's check, else go on
/// with it, and end what is owed as the result allows.
///
/// # Errors
/// A read that fails past its patient tries, a file that can't be read or
/// written, and a `--reported` with no red to report.
pub(super) async fn check(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    args: &PostMergeArgs,
    emit: &mut (dyn FnMut(&str) + Send),
) -> Verb {
    let owed = Place::of(run, &args.project, &args.commit);
    let Some(_hold) = owed.hold(pace).await? else {
        eprintln!(
            "post-merge on {}: another process checks it still: ask again",
            args.commit
        );
        return Ok(Outcome::with_code(Vec::new(), 3));
    };
    let mut progress = owed.read()?;
    if let Some(by) = &args.reported {
        return reported(forge, run, &owed, &mut progress, by).await;
    }
    if progress.settled.is_none() {
        let keep = |progress: &Progress| owed.keep(progress);
        let settled =
            super::landing::post_merge_wait(forge, pace, owed.at, &mut progress, &keep, emit)
                .await?;
        progress.spent = settled.is_none();
        progress.settled = settled;
        owed.keep(&progress)?;
    }
    conclude(run, &owed, &mut progress)
}

/// Make what the settled `progress` asks for, once, and give its lines; exit 3
/// with none settled yet.
fn conclude(run: &Run, place: &Place<'_>, progress: &mut Progress) -> Verb {
    let Some(settled) = progress.settled.clone() else {
        return Ok(Outcome::with_code(Vec::new(), 3));
    };
    let mut lines = settled.lines;
    match settled.ends {
        Ends::Clear => end(run, place, None)?,
        Ends::Infrastructure => {
            lines.push(note_anomaly(
                run,
                place,
                progress,
                "stayed red for the infrastructure's sake after its retries",
            )?);
            end(run, place, None)?;
        }
        Ends::Unknown => {
            let why = lines
                .first()
                .and_then(|line| line.strip_prefix("pipeline unknown "))
                .unwrap_or("it can't be known")
                .to_owned();
            let what = format!("has an unknown result: {why}");
            lines.push(note_anomaly(run, place, progress, &what)?);
            end(run, place, Some(&Standing::Unknown(why)))?;
        }
        Ends::Judged => {
            let (project, commit) = place.at;
            lines.push(progress.reported.as_ref().map_or_else(
                || format!("unreported {project} {commit}"),
                |by| format!("reported {project} {commit} {by}"),
            ));
            if let Some(by) = &progress.reported {
                end(run, place, bug(by).as_ref())?;
            }
        }
    }
    Ok(Outcome::ok(lines))
}

/// What is left of a red reported as `by`: a bug is told on the epic yet.
fn bug(by: &str) -> Option<Standing> {
    by.contains('#').then(|| Standing::Bug(by.to_owned()))
}

/// End what is owed for the commit, or leave `standing` of it.
fn end(run: &Run, place: &Place<'_>, standing: Option<&Standing>) -> Result<(), String> {
    let _lock = StateLock::take(run, CHECKS)?;
    let mut table = run.table()?;
    let told = |table: &StateTable| {
        standing.is_some_and(|standing| {
            table.steps.iter().any(|step| {
                owed_check::all(&step.note).any(|check| {
                    check.project == place.at.0
                        && check.commit == place.at.1
                        && check.standing == *standing
                })
            })
        })
    };
    if !told(&table) && owed_check::settle(&mut table, place.at, standing) {
        run.save_accepting(&table)?;
    }
    Ok(())
}

/// Log the check's anomaly, `what` its CI did, unless a call that was cut off
/// did. Its line.
fn note_anomaly(
    run: &Run,
    place: &Place<'_>,
    progress: &mut Progress,
    what: &str,
) -> Result<String, String> {
    let (project, commit) = place.at;
    let at = format!("post-merge of {project} at {commit}");
    let in_run = |dir: &Path| -> Result<bool, String> {
        let text = read_optional_text(&dir.join("anomalies.md"))?;
        Ok(text.is_some_and(|text| text.contains(&format!("Where: {at}\n"))))
    };
    if let Some(dir) = &progress.anomaly
        && in_run(dir)?
    {
        return Ok(format!("anomaly noted {project} {commit}"));
    }
    progress.anomaly = Some(run.dir.clone());
    place.keep(progress)?;
    let number = log_anomaly(
        run,
        &format!("the default branch's CI of {project} at {commit} {what}"),
        &at,
        "went on; the run ends without a green result of this commit",
        "- the default branch's CI, no bug of the skill",
    )?;
    Ok(format!("anomaly A{number} {project} {commit}"))
}

/// `post-merge --reported <by>`: the red's report is there, the issue `by`,
/// which the forge shows, or the anomaly `A<n>` of this run, which names the
/// commit.
async fn reported(
    forge: &dyn RunForge,
    run: &Run,
    place: &Place<'_>,
    progress: &mut Progress,
    by: &str,
) -> Verb {
    judged(progress, place.at)?;
    if progress.reported.is_none() {
        let issue = by
            .split_once('#')
            .is_some_and(|(project, number)| !project.is_empty() && number.parse::<u64>().is_ok());
        if anomaly_number(by).is_some() {
            tells_of(&run.read_kept("anomalies.md")?, by, place.at.1)?;
        } else if issue {
            forge
                .read_issue(by)
                .await
                .map_err(|error| format!("--reported {by}: {error}"))?;
        } else {
            return Err(format!(
                "--reported `{by}` is neither an issue `<project>#<n>` nor an anomaly `A<n>`"
            ));
        }
        progress.reported = Some(by.to_owned());
        place.keep(progress)?;
    }
    conclude(run, place, progress)
}

/// The number of `A<n>`.
fn anomaly_number(name: &str) -> Option<u32> {
    name.strip_prefix('A')?.parse().ok()
}

/// # Errors
/// Refuses an anomaly `by` that `text`, the run's, does not have, or that does
/// not name `commit`, if by its first 7 digits alone.
fn tells_of(text: &str, by: &str, commit: &str) -> Result<(), String> {
    let starts = |line: &str| {
        let (name, _) = line.split_once(". ")?;
        anomaly_number(name).map(|_| name == by)
    };
    let mut entry = text
        .lines()
        .skip_while(|line| starts(line) != Some(true))
        .peekable();
    if entry.peek().is_none() {
        return Err(format!("the run has no anomaly {by}"));
    }
    let short = commit.get(..7).unwrap_or(commit);
    let mut own = entry
        .enumerate()
        .take_while(|(at, line)| *at == 0 || starts(line).is_none());
    if own.any(|(_, line)| line.contains(short)) {
        return Ok(());
    }
    Err(format!("the anomaly {by} does not name {commit}"))
}

/// # Errors
/// Refuses a commit whose check has no red result to judge.
fn judged(progress: &Progress, (project, commit): (&str, &str)) -> Result<(), String> {
    let red = (progress.settled.as_ref()).is_some_and(|settled| settled.ends == Ends::Judged);
    if red {
        return Ok(());
    }
    Err(format!(
        "no red of {project} at {commit} waits for a report: run `post-merge` for it first"
    ))
}

/// `found --commit <commit>`: file the bug of a red landed commit of
/// `--project`, once, however often the call is cut off.
///
/// # Errors
/// As [`finding::file_found`], and with no such red.
pub(super) fn found(run: &Run, args: &FoundArgs, commit: &str, body: &str) -> Verb {
    ci::full_sha(commit)?;
    if args.kind != "bug" {
        return Err("`--commit` goes with `--kind bug`".to_owned());
    }
    with_forge(&run.epic(), async |forge, pace| {
        let place = Place::of(run, &args.project, commit);
        let Some(_hold) = place.hold(pace).await? else {
            return Err(format!("another process checks {commit} still"));
        };
        let mut progress = place.read()?;
        judged(&progress, place.at)?;
        if progress.reported.is_some() {
            return conclude(run, &place, &mut progress);
        }
        // The kept title goes on where an issue has it, and else was refused.
        let filed = match &progress.title {
            Some(title) => forge
                .find_open_issue(&args.project, title)
                .await
                .map_err(|error| error.to_string())?
                .is_some(),
            None => false,
        };
        if !filed {
            progress.title = Some(args.title.clone());
            place.keep(&progress)?;
        }
        let title = progress.title.clone().unwrap_or_default();
        let marker = marker("post-merge", place.at);
        let own = FoundArgs {
            title,
            marker: Some(marker.clone()),
            ..args.clone()
        };
        let body = format!("{}\n\n{marker}\n", body.trim_end());
        let filed = finding::file_found(forge, run, &own, FoundKind::Bug, &body).await?;
        let issue = filed
            .lines
            .first()
            .and_then(|line| line.split('\t').nth(1))
            .ok_or("`found` named no issue")?;
        progress.reported = Some(issue.to_owned());
        place.keep(&progress)?;
        end(run, &place, bug(issue).as_ref())?;
        Ok(filed)
    })
}

/// The line that tells a call made again what is there already.
fn marker(what: &str, (project, commit): (&str, &str)) -> String {
    format!("<!-- implement-epic:{what}:{project}@{commit} -->")
}

/// Tell each filed bug of a red landed commit on the epic, once, which ends its
/// check. A line for each that could not be told: a later checkpoint does.
///
/// # Errors
/// A state that can't be read or saved.
pub(super) async fn tell(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let mut lines = Vec::new();
    for (step, check) in owed_check::open(&table) {
        let OwedCheck {
            project,
            commit,
            standing: Standing::Bug(issue),
        } = &check
        else {
            continue;
        };
        let at = (project.as_str(), commit.as_str());
        let marker = marker("post-merge-note", at);
        let epic = run.epic();
        let told = async {
            if !marked_by_run(forge, &epic, &marker).await? {
                let text = format!(
                    "The default branch's CI of {project} was red at {commit}, which step `{step}` landed: {issue}.\n\n{marker}\n"
                );
                forge.post_comment(&epic, &text).await?;
            }
            Ok::<(), larch_core::implement_epic::forge::Failure>(())
        };
        match told.await {
            Ok(()) => end(run, &Place::of(run, project, commit), None)?,
            Err(why) => lines.push(format!("post-merge {step} {project} {commit} untold {why}")),
        }
    }
    Ok(lines)
}

/// How an open check stands, in one word.
fn state(run: &Run, check: &OwedCheck) -> Result<(&'static str, Progress), String> {
    let place = Place::of(run, &check.project, &check.commit);
    let progress = place.read()?;
    let word = if matches!(check.standing, Standing::Bug(_)) {
        "note"
    } else if place.is_held() {
        "running"
    } else if progress.reported.is_none() && judged(&progress, place.at).is_ok() {
        "red"
    } else {
        "owed"
    };
    Ok((word, progress))
}

/// Write the kept result of the red `commit` of `project` into `dir`, a step's, whose
/// session judges by it, whichever session's job found it. The file.
///
/// # Errors
/// It has no red to judge, or the file can't be written.
pub(super) fn diagnosis(
    run: &Run,
    dir: &Path,
    (project, commit): (&str, &str),
) -> Result<PathBuf, String> {
    let place = Place::of(run, project, commit);
    let progress = place.read()?;
    judged(&progress, place.at)?;
    let lines = progress.settled.map_or_else(Vec::new, |it| it.lines);
    let name = place.file.with_extension("txt");
    let name = name.file_name().unwrap_or_default().to_string_lossy();
    let path = dir.join(format!("post-merge-{name}"));
    write_atomic(&path, &(lines.join("\n") + "\n"))?;
    Ok(path)
}

/// The scheduler's `post-merge <step> <project> <commit> <state>` lines beside
/// its `verdict`. One that ends the session shows only a red without a report,
/// since the next session goes on with the rest. What needs nothing now, a
/// check at its limit included, shows once nothing else is left.
///
/// # Errors
/// Names a check's file that can't be read.
pub(super) fn lines(run: &Run, table: &StateTable, verdict: &str) -> Result<Vec<String>, String> {
    let word = verdict.split(' ').next().unwrap_or_default();
    let mut lines = Vec::new();
    for (step, check) in owed_check::open(table) {
        let (state, progress) = state(run, &check)?;
        let shows = match (state, word) {
            ("red", _) | (_, "done") => true,
            ("owed", "go" | "wait") => !progress.spent,
            _ => false,
        };
        if shows {
            let OwedCheck {
                project, commit, ..
            } = &check;
            lines.push(format!("post-merge {step} {project} {commit} {state}"));
        }
    }
    Ok(lines)
}

/// What keeps `finish` from ending the epic: each open check.
///
/// # Errors
/// As [`lines`].
pub(super) fn open_lines(run: &Run, table: &StateTable) -> Result<Vec<String>, String> {
    let lines = lines(run, table, "done")?;
    Ok(lines.iter().map(|line| format!("open {line}")).collect())
}

/// Projects and their landed commits.
type Commits<'a> = Vec<&'a (String, String)>;

/// What the runs of a larch without this record show of one step.
#[derive(Default)]
struct Older {
    landed: BTreeSet<(String, String)>,
    /// The `post-merge` jobs that gave a result.
    ended: usize,
    red: bool,
    /// One that gave none was started.
    cut: bool,
    /// The commits that such a job names.
    named: BTreeSet<String>,
    /// Of a session right before this one that broke off.
    broken: bool,
}

impl Older {
    fn read(&mut self, dir: &Path, step: &str) -> Result<(), String> {
        let text = |path: &Path| read_optional_text(path).map(Option::unwrap_or_default);
        let mut landings = Vec::new();
        for name in super::file_names(dir) {
            if name.starts_with("landed-") {
                landings.push(text(&dir.join(name))?);
            }
        }
        let jobs = dir.join("bgjob");
        let mut checks = BTreeSet::new();
        for name in super::file_names(&jobs) {
            if name.starts_with("land-") && name.ends_with(".stdout.log") {
                landings.push(text(&jobs.join(&name))?);
            }
            let number = name.strip_prefix("post-merge-");
            checks.extend(number.and_then(|rest| rest.split('.').next()?.parse::<u32>().ok()));
        }
        let ends = ["merged", "already-merged"].map(|word| format!("{word} {step}"));
        for output in &landings {
            if ends.iter().any(|end| last_line(output).trim() == end) {
                let commits = super::landing::landed_commits(output);
                self.landed.extend(
                    commits.map(|(project, commit)| (project.to_owned(), commit.to_owned())),
                );
            }
        }
        if let Ok(handback) = parse_owner_v2(&text(&dir.join("handback.md"))?, step)
            && handback.owner.verdict == Verdict::Merged
        {
            let owner = &handback.owner;
            self.landed.extend(
                owner.mr.iter().zip(&owner.merged).map(|(pr, commit)| {
                    (project_of(pr).unwrap_or(pr).to_owned(), commit.to_owned())
                }),
            );
        }
        for job in checks {
            let of = |end: &str| text(&jobs.join(format!("post-merge-{job}.{end}")));
            if of("result.env")?.lines().any(|line| line == "BGJOB_RC=0") {
                self.ended += 1;
                self.red |= of("stdout.log")?.contains("pipeline red ");
            } else {
                self.cut = true;
                let said = of("stderr.log")?;
                let named = said
                    .lines()
                    .filter_map(|line| line.strip_prefix("post-merge on ")?.split(':').next());
                self.named.extend(named.map(str::to_owned));
            }
        }
        Ok(())
    }

    /// The commits whose check is still owed, and those of which that can't be
    /// told.
    fn judge(&self) -> (Commits<'_>, Commits<'_>) {
        let all = || self.landed.iter();
        if self.ended >= self.landed.len() {
            // Whether a red one's bug was filed is not known.
            let doubted = self.red && self.broken;
            return (Vec::new(), all().filter(|_| doubted).collect());
        }
        if self.ended > 0 {
            return all().partition(|(_, commit)| self.named.contains(commit));
        }
        if self.cut || self.broken {
            (all().collect(), Vec::new())
        } else {
            (Vec::new(), all().collect())
        }
    }
}

/// [`adopt_older`]. A run of an older larch that can't be read stops no
/// session: an anomaly says so, and this gives its line.
///
/// # Errors
/// An anomaly that can't be written.
pub(super) fn adopt(run: &Run) -> Result<Option<String>, String> {
    let Err(why) = adopt_older(run) else {
        return Ok(None);
    };
    let what = format!("the checks of earlier merges can't be read: {why}");
    let number = log_anomaly(
        run,
        &what,
        "the files of the loop's earlier runs",
        "went on without them",
        "-",
    )?;
    Ok(Some(format!("anomaly A{number} {what}")))
}

/// Take over the checks that the loop's earlier sessions of a larch without
/// this record left: owed where their files show it, and one anomaly for those
/// where they don't, rather than checking every old merge again.
///
/// # Errors
/// A state or a file of a run that can't be read or written.
fn adopt_older(run: &Run) -> Result<(), String> {
    let Some(looped) = loop_of(run).filter(|dir| dir.is_dir()) else {
        return Ok(());
    };
    let dir = checks_dir(run);
    if dir.join(ADOPTED).exists() {
        return Ok(());
    }
    let broken: BTreeSet<PathBuf> = just_broken(run)?
        .into_iter()
        .flat_map(|(_, runs)| runs)
        .collect();
    let mut steps: BTreeMap<String, Older> = BTreeMap::new();
    let (_, key) = run.session();
    for row in ledger::ledger(&looped)?
        .iter()
        .take_while(|row| row.id != key)
    {
        for old in ledger::session_runs(&looped, &run.epic(), row.session, &row.id)? {
            for step in super::file_names(&old.join("steps")) {
                let found = steps.entry(step.clone()).or_default();
                let had = found.landed.len();
                found.read(&old.join("steps").join(&step), &step)?;
                found.broken |= found.landed.len() > had && broken.contains(&old);
            }
        }
    }
    let _lock = StateLock::take(run, CHECKS)?;
    let mut table = run.table()?;
    let (mut changed, mut doubted) = (false, Vec::new());
    for step in table.steps.iter_mut().filter(|step| step.state.is_landed()) {
        let Some(older) = steps.get(&step.name) else {
            continue;
        };
        let (owed, unsure) = older.judge();
        for (project, commit) in owed {
            let note = owed_check::owe(&step.note, project, commit);
            changed |= note != step.note;
            step.note = note;
        }
        let known: Vec<OwedCheck> = owed_check::all(&step.note).collect();
        let unsure = unsure
            .into_iter()
            .filter(|(_, commit)| known.iter().all(|check| check.commit != *commit));
        doubted.extend(unsure.map(|(project, commit)| format!("{project} at {commit}")));
    }
    if changed {
        run.save_table(&table)?;
    }
    if !doubted.is_empty() && !dir.join(DOUBTED).exists() {
        log_anomaly(
            run,
            &format!(
                "whether the default branch's CI was checked after these merges of earlier sessions is not known: {}",
                doubted.join(", ")
            ),
            "the files of the loop's earlier runs",
            "went on without checking them again",
            "- a session of an older larch, no bug of the skill",
        )?;
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        write_atomic(&dir.join(DOUBTED), "")?;
    }
    Ok(())
}

/// The epic has the checks that [`adopt_older`] took over.
///
/// # Errors
/// A mark that can't be written.
pub(super) fn adopted(run: &Run) -> Result<(), String> {
    let mark = checks_dir(run).join(ADOPTED);
    if loop_of(run).is_none_or(|dir| !dir.is_dir()) || mark.exists() {
        return Ok(());
    }
    fs::create_dir_all(checks_dir(run)).map_err(|error| format!("{}: {error}", mark.display()))?;
    write_atomic(&mark, "")
}
