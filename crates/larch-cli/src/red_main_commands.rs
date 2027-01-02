//! `larch red-main`: whoever starts work looks whether the default branch is
//! red, and one session repairs it (#10291).

mod repairing;

#[cfg(test)]
pub use repairing::agree;

use crate::{
    blocker_commands::resolve_repo_for,
    github_service::{ServiceFailure, with_github_service_policy},
    gitlab_service::{current_gitlab_origin, with_gitlab_client},
    implement_epic_commands::{
        binding::lift_watch,
        bindings::{self, larch_state_dir},
        holding,
    },
};
use clap::{Args, Subcommand, ValueEnum};
use larch_adapters::{
    SystemProcessIdentityHost,
    forge::GitLabOrigin,
    github::{GitHubRepair, GitHubRunForge},
    gitlab::{GitLabRepair, GitLabRunForge, claim_ref::CLAIMS},
};
use larch_core::{
    ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID, GitHubTransportPolicy, ProcessIdentityHost,
    RecordedProcessIdentity,
    gitlab::GitLabLifecycleConfig,
    implement_epic::{forge::Failure, read_dir_optional, read_optional},
    machine_room, private_atomic_write, read_live_process_identity,
    red_main::{
        claim::{Claim, Me, Seen, Skill, short_hash},
        enter::{Entered, Entry, RepairForge, Reported, enter, is_green, unclaimed},
        land::{LandForge, Own, give_up, replace_agent, withdraw},
    },
    validate_process_identity,
};
use std::{
    fmt::Write as _,
    fs,
    os::unix::fs::DirBuilderExt as _,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

/// The attempts of runs that this machine has dealt with.
const REPORTED_FILE: &str = "reported.json";
/// Stands for the agent of a repair while it was taken from one and no other has it.
const NOBODY: &str = "-";
/// How long a command waits for another one of the same repair. One step takes less.
#[cfg(not(test))]
const LOCK_WAIT: Duration = Duration::from_mins(2);
#[cfg(test)]
const LOCK_WAIT: Duration = Duration::from_millis(100);
/// Between two looks of a wait.
const WAIT_SECONDS: u64 = 60;
/// The most failures that the answer names.
const SHOWN_FAILURES: usize = 10;

#[derive(Subcommand)]
pub enum RedMainCommand {
    /// Read the default branch, and claim its repair if it is red and free.
    Enter(EnterArguments),
    /// Have one reviewer read this session's repair in its worktree.
    Review(repairing::ReviewArguments),
    /// Merge this session's reviewed repair once its checks are good.
    Land(repairing::LandArguments),
    /// Leave the repair to the next session that asks.
    GiveUp(repairing::GiveUpArguments),
}

#[derive(Args)]
pub struct EnterArguments {
    /// The repository as owner/name; the one of this directory by default.
    #[arg(long)]
    repo: Option<String>,
    /// The agent that repairs, by the name that `/implement-epic` gave it.
    #[arg(long)]
    repair: Option<String>,
    /// The skill that asks.
    #[arg(long, value_enum)]
    skill: SkillArgument,
    /// This run may merge a pull request.
    #[arg(long)]
    may_merge: bool,
    /// Ask again for up to so many seconds while main isn't good and this
    /// session has nothing to do about it.
    #[arg(long, default_value_t = 0)]
    wait_seconds: u64,
}

#[derive(Clone, Copy, ValueEnum)]
enum SkillArgument {
    Implement,
    Design,
    ImplementEpic,
}

impl From<SkillArgument> for Skill {
    fn from(skill: SkillArgument) -> Self {
        match skill {
            SkillArgument::Implement => Self::Implement,
            SkillArgument::Design => Self::Design,
            SkillArgument::ImplementEpic => Self::ImplementEpic,
        }
    }
}

/// Run the command. Without an answer from GitHub it says so and succeeds:
/// nobody's work waits because main can't be read.
pub fn run(command: &RedMainCommand) -> ExitCode {
    print!("{}", told(command));
    ExitCode::SUCCESS
}

/// What the command prints.
pub fn told(command: &RedMainCommand) -> String {
    let (key, answer) = match command {
        RedMainCommand::Enter(arguments) => {
            let again = || enter_command(arguments);
            let entered = wait(again, arguments.wait_seconds, thread::sleep);
            ("RED_MAIN", entered.map(|own| answer(&own)))
        }
        RedMainCommand::Review(arguments) => {
            ("RED_MAIN_REVIEW", repairing::review_command(arguments))
        }
        RedMainCommand::Land(arguments) => ("RED_MAIN_LAND", repairing::land_command(arguments)),
        RedMainCommand::GiveUp(arguments) => {
            ("RED_MAIN_CLAIM", repairing::give_up_command(arguments))
        }
    };
    match answer {
        Ok(text) => text,
        Err(error) => format!(
            "{key}={}\nRED_MAIN_DETAIL={}\n",
            Entry::Unknown.as_str(),
            larch_core::sanitize_diagnostic_line(&error)
        ),
    }
}

/// Ask by `again` until the answer is one to act on, or `seconds` are over.
fn wait(
    again: impl Fn() -> Result<Entered, String>,
    seconds: u64,
    sleep: impl Fn(Duration),
) -> Result<Entered, String> {
    let mut left = seconds;
    loop {
        let entered = again();
        let is_open = entered.as_ref().map_or(true, |own| {
            !matches!(own.entry, Entry::Green | Entry::NoRuns | Entry::Mine)
        });
        if left == 0 || !is_open {
            return entered;
        }
        let pause = left.min(WAIT_SECONDS);
        sleep(Duration::from_secs(pause));
        left -= pause;
    }
}

/// Whether the repair with these emergency issues begins later.
pub type Paused<'a> = &'a dyn Fn(&[String]) -> Result<bool, String>;

/// `enter` for a run of `/implement-epic`, whose landings may merge. A repair that is
/// ready needs no agent while the merge queue has it, or while a person has to approve it.
///
/// `paused` tells of the emergency issues of a repair that nobody has whether the run
/// begins it later. Then it stays free for others.
///
/// # Errors
/// Why nothing is known.
pub fn enter_for_epic(
    project: &str,
    is_gitlab: bool,
    paused: Option<Paused<'_>>,
) -> Result<Entered, String> {
    let place = Place::for_epic(project, is_gitlab)?;
    let mut waits = false;
    if let Some(paused) = paused {
        let now = jiff::Timestamp::now().as_second();
        let free = place.ask(now, async |repair| unclaimed(repair).await)?;
        if let Some(claim) = free {
            waits = paused(&issues_of(&claim))?;
        }
    }
    let mut entered = enter_at(&place, SkillArgument::ImplementEpic, true, waits)?;
    let change = entered.change().map(|change| change.number);
    if let Some(number) = change.filter(|_| entered.entry == Entry::Mine) {
        let now = jiff::Timestamp::now().as_second();
        let look = place.ask(now, async |forge| forge.look(number, Some(0)).await)?;
        if look.is_queued {
            entered.entry = Entry::Verifying;
        } else if !look.needs_work()
            && place.ask(now, async |forge| forge.owes_approval(number).await)?
        {
            entered.entry = Entry::Waiting;
        }
    }
    Ok(entered)
}

/// Give the repair of `project` to the agent of the run in `run` that names itself
/// `repair`. No command of another one is answered as the owner's from now on.
///
/// # Errors
/// The session's file can't be written.
pub fn give_to_agent(
    project: &str,
    is_gitlab: bool,
    repair: &str,
    run: &Path,
) -> Result<(), String> {
    let (sessions, token) = Sessions::open(&Place::for_epic(project, is_gitlab)?)?;
    sessions.keep_run(&token, run)?;
    sessions.give_to(&token, repair)
}

/// Take the repair of `project` from its agent `repair`, which has ended.
///
/// # Errors
/// The session's file can't be read or removed.
pub fn take_from_agent(project: &str, is_gitlab: bool, repair: &str) -> Result<(), String> {
    let (sessions, token) = Sessions::open(&Place::for_epic(project, is_gitlab)?)?;
    sessions.take_from(&token, repair)
}

/// Take the repair of `project` from its agent, which fell silent, and have it made
/// anew. Whether that is done; else a merge that it asked for is waited for.
///
/// # Errors
/// Why nothing is known, or the session's file can't be written.
pub fn replace_agent_for_epic(project: &str, is_gitlab: bool) -> Result<bool, String> {
    let place = Place::for_epic(project, is_gitlab)?;
    let (sessions, token) = Sessions::open(&place)?;
    let own = Own {
        token: &token,
        now: jiff::Timestamp::now().as_second(),
        waited: 0,
    };
    let _alone = sessions.alone(&token)?;
    let first = sessions.agent(&token)?;
    // First: it never gets to know the new branch, also after a stop in between.
    sessions.give_to(&token, NOBODY)?;
    let is_done = place.ask(own.now, async |forge| {
        replace_agent(forge, forge, own).await
    });
    if is_done != Ok(true) {
        match first {
            Some(first) => sessions.give_to(&token, &first)?,
            None => sessions.take_from(&token, NOBODY)?,
        }
    }
    is_done
}

/// Leave the repair of `project` to any session, as [`give_up`], once no agent works on it
/// any more. The one that had it last, or fell silent, may not act on it after that.
///
/// # Errors
/// Why nothing is known, or the session's file can't be removed.
pub fn give_up_for_epic(project: &str, is_gitlab: bool) -> Result<(), String> {
    let place = Place::for_epic(project, is_gitlab)?;
    let (sessions, token) = Sessions::open(&place)?;
    let own = Own {
        token: &token,
        now: jiff::Timestamp::now().as_second(),
        waited: 0,
    };
    let _alone = sessions.alone(&token)?;
    larch_adapters::remove_file_if_present(&sessions.agent_file(&token))?;
    place
        .ask(own.now, async |forge| give_up(forge, own).await)
        .map(drop)
}

/// Take the repair of `project` out of the merge queue, if an agent of the run in `run`
/// submitted it: that agent may have ended since, and no other command would do it.
///
/// # Errors
/// Why that isn't known. It may merge then.
pub fn withdraw_for_epic(project: &str, is_gitlab: bool, run: &Path) -> Result<(), String> {
    let sessions = Sessions::of(project)?;
    for token in sessions.of_run(run)? {
        let place = Place::for_epic(project, is_gitlab)?;
        let own = Own {
            token: &token,
            now: jiff::Timestamp::now().as_second(),
            waited: 0,
        };
        let _alone = sessions.alone(&token)?;
        let reviewed = sessions.reviewed_change(&token);
        place.ask(own.now, async |forge| {
            withdraw(forge, forge, own, reviewed).await
        })?;
    }
    Ok(())
}

/// Whether the emergency issue `number` of `project` is open.
///
/// # Errors
/// Why that can't be read, as of an issue that is gone or no longer shows itself to
/// be larch's: that is no proof that anybody closed it.
pub fn is_open_for_epic(project: &str, is_gitlab: bool, number: u64) -> Result<bool, String> {
    let place = Place::for_epic(project, is_gitlab)?;
    let now = jiff::Timestamp::now().as_second();
    let issue = place.ask(now, async |repair| repair.issue(number).await)?;
    let issue =
        issue.ok_or_else(|| format!("#{number} is no emergency issue of larch any more"))?;
    Ok(issue.open)
}

/// Whether the default branch of `project` is green. Claims nothing.
///
/// # Errors
/// Why that can't be read.
pub fn is_green_for_epic(project: &str, is_gitlab: bool) -> Result<bool, String> {
    let place = Place::for_epic(project, is_gitlab)?;
    let now = jiff::Timestamp::now().as_second();
    place.ask(now, async |repair| is_green(repair).await)
}

/// The emergency issues of the claim.
pub fn issues(entered: &Entered) -> Vec<String> {
    entered.claim.as_ref().map_or_default(issues_of)
}

fn issues_of(claim: &Claim) -> Vec<String> {
    let issues = claim.incidents.iter().filter_map(|incident| incident.issue);
    issues.map(|issue| issue.to_string()).collect()
}

/// The repository that a command names, the sessions of this machine there, and the
/// token of this one.
fn opened(repo: Option<&str>) -> Result<(Place, Sessions, String), String> {
    let place = Place::of(repo)?;
    let (sessions, token) = Sessions::open(&place)?;
    Ok((place, sessions, token))
}

fn enter_command(arguments: &EnterArguments) -> Result<Entered, String> {
    let (place, sessions, token) = opened(arguments.repo.as_deref())?;
    let repair = arguments.repair.as_deref();
    // The agent that lost the repair asks for `/implement-epic`.
    if repair.is_none() && !matches!(arguments.skill, SkillArgument::ImplementEpic) {
        sessions.take_from(&token, NOBODY)?;
    }
    let entered = sessions.as_agent(&token, repair, || {
        enter_at(&place, arguments.skill, arguments.may_merge, false)
    })?;
    Ok(entered.unwrap_or_else(|| Entered::new(Entry::Claimed, None, None)))
}

#[cfg(test)]
thread_local! {
    /// The forge of every repository that a test asks about.
    pub static TEST_REPAIRS: std::cell::RefCell<Option<std::sync::Arc<dyn Repairs>>> = const { std::cell::RefCell::new(None) };
    /// Whether a test's sessions are processes of this machine. Then only the answers
    /// of `ps` are made up.
    pub static TEST_REAL_PROCESSES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Who says whether the process of a session lives.
#[cfg(not(test))]
fn process_host() -> Box<dyn ProcessIdentityHost> {
    Box::new(SystemProcessIdentityHost::new())
}

/// A test starts no `ps`: its sessions have the processes of its thread, these two, or
/// real ones.
#[cfg(test)]
fn process_host() -> Box<dyn ProcessIdentityHost> {
    use larch_test_support::{
        AnsweringRunner, AskedCommand, FAKE_CHILD_PID, FAKE_DAEMON_PID, FakeProcess,
        FakeProcessHost, ProcessOutputBuilder,
    };
    if TEST_REAL_PROCESSES.get() {
        let ps = |asked: &AskedCommand| {
            let said = ProcessOutputBuilder::success().stdout("Thu Jan 1 00:00:00 2026 claude\n");
            matches!(asked.line()[..], ["ps", "-p", ..]).then(|| said.build())
        };
        return Box::new(SystemProcessIdentityHost::with_runner(
            AnsweringRunner::new(ps),
        ));
    }
    if let Some(processes) = bindings::test_processes() {
        return Box::new(FakeProcessHost::on(processes));
    }
    let live = [FAKE_DAEMON_PID, FAKE_CHILD_PID].map(|pid| (pid, FakeProcess::Live));
    Box::new(FakeProcessHost::new(&live))
}

fn enter_at(
    place: &Place,
    skill: SkillArgument,
    may_merge: bool,
    waits: bool,
) -> Result<Entered, String> {
    let (sessions, token) = Sessions::open(place)?;
    let mut reported = sessions.reported();
    let known = reported.clone();
    let now = jiff::Timestamp::now();
    let me = Me {
        token: &token,
        skill: skill.into(),
        may_merge,
        owner_gone: false,
        waits,
        incident: &short_hash(&format!("{token} {now}")),
        now: now.as_second(),
    };
    let is_gone = |token: &str| sessions.is_gone(&*process_host(), token);
    let entered = place.ask(me.now, async |repair| {
        enter(repair, &me, &is_gone, &mut reported).await
    });
    // What was dealt with before an error doesn't have to be read again.
    if reported != known {
        sessions.keep_reported(&reported)?;
    }
    let entered = entered?;
    let owner = entered.claim.as_ref().and_then(|own| own.owner.as_ref());
    sessions.clean(&*process_host(), owner.map(|owner| owner.token.as_str()));
    Ok(entered)
}

/// The answer as `KEY=value` lines.
fn answer(entered: &Entered) -> String {
    let mut text = format!("RED_MAIN={}\n", entered.entry.as_str());
    let mut line = |key: &str, value: &str| {
        let _ = writeln!(text, "RED_MAIN_{key}={value}");
    };
    if let Some(run) = entered.run {
        line("RUN", &run.to_string());
    }
    if let Some(commit) = &entered.commit {
        line("COMMIT", commit);
    }
    if entered.reds.len() > 1 {
        let reds: Vec<_> = entered.reds.iter().map(u64::to_string).collect();
        line("RUNS", &reds.join(","));
    }
    if entered.red_commits.len() > 1 {
        line("COMMITS", &entered.red_commits.join(","));
    }
    let is_mine = entered.entry == Entry::Mine;
    if let Some(branch) = entered.branch().filter(|_| is_mine) {
        line("BRANCH", &branch);
    }
    if let Some(change) = entered.change() {
        line("CHANGE", &change.number.to_string());
        line("HEAD", &change.head);
    }
    let incidents = entered.claim.iter().flat_map(|claim| &claim.incidents);
    let issues = issues(entered);
    if !issues.is_empty() {
        line("ISSUES", &issues.join(","));
    }
    for failure in incidents
        .flat_map(|incident| &incident.failures)
        .take(SHOWN_FAILURES)
    {
        line("FAILURE", &failure.display());
    }
    if let Some(unread) = &entered.unread {
        line("UNREAD", &larch_core::sanitize_diagnostic_line(unread));
    }
    if let Some(problem) = &entered.problem {
        line("DETAIL", &larch_core::sanitize_diagnostic_line(problem));
    }
    text
}

/// What a forge does for a repair.
pub trait Repairs: RepairForge + LandForge {}

impl<T: RepairForge + LandForge> Repairs for T {}

/// The repository that a command is about.
struct Place {
    project: String,
    /// The checkout's own place on GitLab, if it is there.
    gitlab: Option<GitLabOrigin>,
}

impl Place {
    fn of(repo: Option<&str>) -> Result<Self, String> {
        #[cfg(test)]
        if let Some(place) = repo.and_then(Self::of_test) {
            return Ok(place);
        }
        let gitlab = current_gitlab_origin();
        let own = gitlab.as_ref().map(|origin| origin.project.as_str());
        let project = own.map_or_else(
            || resolve_repo_for(repo),
            |own| Some(repo.unwrap_or(own).to_owned()),
        );
        let project = project.ok_or("no repository: give --repo owner/name")?;
        Ok(Self { project, gitlab })
    }

    /// That of `project` on the forge of a test.
    #[cfg(test)]
    fn of_test(project: &str) -> Option<Self> {
        let project = project.to_owned();
        let gitlab = None;
        TEST_REPAIRS.with_borrow(|forge| forge.is_some().then_some(Self { project, gitlab }))
    }

    /// That of a project of a run.
    fn for_epic(project: &str, is_gitlab: bool) -> Result<Self, String> {
        #[cfg(test)]
        if let Some(place) = Self::of_test(project) {
            return Ok(place);
        }
        let gitlab = is_gitlab.then(|| {
            current_gitlab_origin().ok_or("the working directory's `origin` is no GitLab remote")
        });
        Ok(Self {
            project: project.to_owned(),
            gitlab: gitlab.transpose()?,
        })
    }

    /// Ask the forge about the repository, at `now`.
    fn ask<T>(
        &self,
        now: i64,
        work: impl AsyncFnOnce(&dyn Repairs) -> Result<T, Failure>,
    ) -> Result<T, String> {
        // In a runtime, as the real ones: what `work` calls must bear that (#10666).
        #[cfg(test)]
        if let Some(forge) = TEST_REPAIRS.with_borrow(Clone::clone) {
            let runtime = larch_adapters::runtime::LarchRuntime::current_thread();
            let runtime = runtime.map_err(|error| error.to_string())?;
            let done = runtime.block_on(async { work(&*forge).await });
            return done.map_err(|error| error.detail);
        }
        let project = &self.project;
        let done = if let Some(origin) = &self.gitlab {
            let watch = lift_watch()?;
            with_gitlab_client(origin, async |client, stop| {
                let forge = GitLabRunForge::new(client, GitLabLifecycleConfig::default(), stop)
                    .with_lift_watch(watch);
                let repair = GitLabRepair::new(&forge, project, CLAIMS);
                work(&repair).await.map_err(|error| error.detail)
            })
        } else {
            with_github_service_policy(GitHubTransportPolicy::epic(), async |service, stop| {
                let forge = GitHubRunForge::new(service, stop);
                let repair = GitHubRepair::new(&forge, project, now);
                work(&repair).await.map_err(|error| error.detail)
            })
        };
        done.map_err(ServiceFailure::into_detail)
    }
}

/// The process of the session that this command runs for: the one that its call names,
/// or else the one that Claude Code names to every command of a session.
///
/// # Errors
/// Neither names a live process.
pub fn session_process() -> Result<RecordedProcessIdentity, String> {
    let host = process_host();
    [ENV_LARCH_CLAUDE_PID, ENV_CLAUDE_PID]
        .into_iter()
        .filter_map(bindings::env)
        .find_map(|pid| live(&*host, &pid))
        .ok_or_else(|| {
            format!(
                "neither {ENV_LARCH_CLAUDE_PID} nor {ENV_CLAUDE_PID} names the session's process"
            )
        })
}

fn live(host: &dyn ProcessIdentityHost, pid: &str) -> Option<RecordedProcessIdentity> {
    let pid = pid.parse::<i32>().ok().filter(|pid| *pid > 0)?;
    read_live_process_identity(host, pid, "")
}

/// The sessions of this machine that asked about one repository. Each has a
/// file with its process, named by its token.
struct Sessions {
    directory: PathBuf,
}

impl Sessions {
    /// Those of `project`.
    fn of(project: &str) -> Result<Self, String> {
        Ok(Self {
            // A forge takes a name in any case.
            directory: larch_state_dir()?
                .join("red-main")
                .join(short_hash(&project.to_ascii_lowercase())),
        })
    }

    /// The sessions of `place`, and the token of this one.
    fn open(place: &Place) -> Result<(Self, String), String> {
        let sessions = Self::of(&place.project)?;
        let token = sessions.start(&session_process()?)?;
        Ok((sessions, token))
    }

    /// Write down the session of `process`, and return its token. The same
    /// process always gets the same one.
    fn start(&self, process: &RecordedProcessIdentity) -> Result<String, String> {
        let born = process
            .birth_identity
            .as_ref()
            .ok_or("the session's process has no birth time")?
            .wire_value();
        let token = short_hash(&format!(
            "{} {born} {}",
            process.pid,
            self.directory.display()
        ));
        let text = serde_json::to_string(process).map_err(|error| error.to_string())?;
        self.write(&token, &text)?;
        Ok(token)
    }

    /// Whether the session with `token` was one of this machine and has ended.
    fn is_gone(&self, host: &dyn ProcessIdentityHost, token: &str) -> bool {
        fs::read_to_string(self.directory.join(token))
            .ok()
            .and_then(|text| serde_json::from_str::<RecordedProcessIdentity>(&text).ok())
            .is_some_and(|process| validate_process_identity(host, &process).proves_gone(&process))
    }

    /// Remove the files of sessions that have ended, but for the claim's owner.
    fn clean(&self, host: &dyn ProcessIdentityHost, owner: Option<&str>) {
        let files = fs::read_dir(&self.directory).into_iter().flatten();
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name != REPORTED_FILE && Some(name.as_str()) != owner && self.is_gone(host, &name) {
                let _ = fs::remove_file(file.path());
                let _ = fs::remove_dir_all(self.directory.join(format!("{name}.d")));
            }
        }
    }

    fn reported(&self) -> Reported {
        let text = fs::read_to_string(self.directory.join(REPORTED_FILE)).unwrap_or_default();
        let whole = |seen: Vec<Seen>| seen.into_iter().map(|own| (own, None)).collect();
        serde_json::from_str::<Vec<_>>(&text).map_or_else(
            // An earlier larch kept the attempts alone.
            |_| serde_json::from_str(&text).map_or_else(|_| Reported::new(), whole),
            Reported::from_iter,
        )
    }

    fn keep_reported(&self, reported: &Reported) -> Result<(), String> {
        let all: Vec<_> = reported.iter().collect();
        let text = serde_json::to_string(&all).map_err(|error| error.to_string())?;
        self.write(REPORTED_FILE, &text)
    }

    /// The file with the agent that `/implement-epic` gave the repair of the session
    /// with `token` to.
    fn agent_file(&self, token: &str) -> PathBuf {
        self.directory.join(format!("{token}.d")).join("agent")
    }

    fn agent(&self, token: &str) -> Result<Option<String>, String> {
        match fs::read_to_string(self.agent_file(token)) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("who repairs can't be read: {error}")),
        }
    }

    /// Whether the caller that names itself `repair` may act on the repair of the
    /// session with `token`. While an agent has it, nobody else may, and one that has
    /// it no more never may.
    fn serves(&self, token: &str, repair: Option<&str>) -> Result<bool, String> {
        Ok(self.agent(token)?.as_deref() == repair)
    }

    /// Let the caller that names itself `repair` do `act` on the repair of the session
    /// with `token`; `None`, and nothing done, when it has the repair no more. All that an
    /// agent does to the claim, its issues and the merge goes through here, and so does
    /// its replacement: so nothing of the first agent comes after the next has begun.
    fn as_agent<T>(
        &self,
        token: &str,
        repair: Option<&str>,
        act: impl FnOnce() -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let _alone = self.alone(token)?;
        if !self.serves(token, repair)? {
            return Ok(None);
        }
        act().map(Some)
    }

    /// The lock under which one caller at a time acts on the repair of the session with
    /// `token`. It ends with its process.
    fn alone(&self, token: &str) -> Result<fs::File, String> {
        let directory = self.directory.join(format!("{token}.d"));
        make_private(&directory)?;
        let begin = Instant::now();
        loop {
            if let Some(lock) = machine_room::try_lock(&directory.join("lock"))? {
                return Ok(lock);
            }
            if begin.elapsed() >= LOCK_WAIT {
                return Err("another command of the repair is still at work".to_owned());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn give_to(&self, token: &str, repair: &str) -> Result<(), String> {
        let directory = self.directory.join(format!("{token}.d"));
        make_private(&directory)?;
        private_atomic_write(&self.agent_file(token), repair, &directory)
            .map_err(|error| error.to_string())
    }

    /// The file with the directory of the run whose agent has the repair.
    fn run_file(&self, token: &str) -> PathBuf {
        self.directory.join(format!("{token}.d")).join("run")
    }

    fn keep_run(&self, token: &str, run: &Path) -> Result<(), String> {
        let directory = self.directory.join(format!("{token}.d"));
        make_private(&directory)?;
        let run = run.to_str().ok_or("the run's directory is no text")?;
        private_atomic_write(&self.run_file(token), run, &directory)
            .map_err(|error| error.to_string())
    }

    /// The tokens of the sessions whose last agent for the repair was of the run in `run`.
    fn of_run(&self, run: &Path) -> Result<Vec<String>, String> {
        let unread = |error: std::io::Error| format!("who repairs can't be read: {error}");
        let run = fs::canonicalize(run).map_err(unread)?;
        let mut tokens = Vec::new();
        for file in read_dir_optional(&self.directory)?.into_iter().flatten() {
            let name = file.map_err(unread)?.file_name();
            let Some(token) = name.to_str().and_then(|name| name.strip_suffix(".d")) else {
                continue;
            };
            let of = read_optional(&self.run_file(token))?;
            if of.is_some_and(|of| fs::canonicalize(of).is_ok_and(|of| of == run)) {
                tokens.push(token.to_owned());
            }
        }
        Ok(tokens)
    }

    /// Why the run whose agent has the repair lets nothing merge now. A repair of no run
    /// has nobody who could stop it so.
    fn stopped(&self, token: &str, repair: Option<&str>) -> Result<Option<String>, String> {
        if repair.is_none() {
            return Ok(None);
        }
        holding::stops(&self.run(token)?)
    }

    /// The directory of the run whose agent has the repair.
    fn run(&self, token: &str) -> Result<PathBuf, String> {
        fs::read_to_string(self.run_file(token))
            .map(PathBuf::from)
            .map_err(|error| format!("the run of the repair can't be read: {error}"))
    }

    /// Take the repair from `repair`, if it has it.
    fn take_from(&self, token: &str, repair: &str) -> Result<(), String> {
        if self.agent(token)?.as_deref() == Some(repair) {
            larch_adapters::remove_file_if_present(&self.agent_file(token))?;
        }
        Ok(())
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        make_private(&self.directory)?;
        private_atomic_write(&self.directory.join(name), text, &self.directory)
            .map_err(|error| error.to_string())
    }
}

fn make_private(directory: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .map_err(|error| format!("cannot make larch's state directory: {error}"))
}

#[cfg(test)]
mod tests {
    use super::{NOBODY, REPORTED_FILE, Sessions, answer, live, wait};
    use larch_core::red_main::{
        claim::{Seen, short_hash},
        enter::{Entered, Entry, Reported},
    };
    use larch_test_support::{FAKE_CHILD_PID, FAKE_DAEMON_PID, FakeProcess, FakeProcessHost};
    use std::{
        cell::Cell, collections::BTreeSet, fs, os::unix::fs::PermissionsExt as _, time::Duration,
    };

    /// While a command of the agent is at work, the repair can't be taken from it, and one
    /// that comes later does nothing.
    #[test]
    fn one_agent_at_a_time_acts_on_a_repair() {
        let root = tempfile::tempdir().expect("a directory");
        let sessions = Sessions {
            directory: root.path().join("red-main/r"),
        };
        sessions.give_to("t", "first").expect("given");
        let during = sessions.as_agent("t", Some("first"), || Ok(sessions.alone("t").is_err()));
        assert_eq!(during, Ok(Some(true)));
        sessions.alone("t").expect("free again");
        sessions.give_to("t", "second").expect("given");
        let late = sessions.as_agent("t", Some("first"), || -> Result<(), String> {
            panic!("the first one has it no more")
        });
        assert_eq!(late, Ok(None));
    }

    #[test]
    fn a_session_keeps_its_token_until_its_process_ends() {
        let root = tempfile::tempdir().expect("a directory");
        let sessions = Sessions {
            directory: root.path().join("red-main/r"),
        };
        let [own, other] = [FAKE_DAEMON_PID, FAKE_CHILD_PID];
        let both = &FakeProcessHost::new(&[(own, FakeProcess::Live), (other, FakeProcess::Live)]);
        let one = &FakeProcessHost::new(&[(own, FakeProcess::Live)]);
        let start = |pid: i32| {
            let process = live(both, &pid.to_string()).expect("live");
            sessions.start(&process).expect("a token")
        };
        let (token, ended) = (start(own), start(other));
        assert_eq!(start(own), token);
        assert_ne!(ended, token);
        assert!(!sessions.is_gone(both, &ended));
        assert!(sessions.is_gone(one, &ended));
        assert!(!sessions.is_gone(one, &token));
        // Another machine's session proves nothing here.
        assert!(!sessions.is_gone(one, &short_hash("another")));
        let file = sessions.directory.join(&ended);
        let mode = |path| fs::metadata(path).expect("a file").permissions().mode() & 0o777;
        assert_eq!((mode(&file), mode(&sessions.directory)), (0o600, 0o700));
        sessions.clean(one, Some(&ended));
        assert!(file.exists());
        sessions.clean(one, None);
        assert!(!file.exists() && sessions.directory.join(token).exists());
        assert_eq!((live(one, ""), live(one, "0")), (None, None));
    }

    #[test]
    fn one_agent_at_most_has_the_repair() {
        let root = tempfile::tempdir().expect("a directory");
        let sessions = Sessions {
            directory: root.path().join("r"),
        };
        let who = [None, Some("1-5"), Some("2-9")];
        let served = || who.map(|own| sessions.serves("t", own).expect("read"));
        assert_eq!(served(), [true, false, false]);
        sessions.give_to("t", "1-5").expect("given");
        assert_eq!(served(), [false, true, false]);
        sessions.give_to("t", NOBODY).expect("taken");
        assert_eq!(served(), [false; 3]);
        sessions.give_to("t", "2-9").expect("given");
        // The end of the first takes nothing from the second.
        sessions.take_from("t", "1-5").expect("no change");
        assert_eq!(served(), [false, false, true]);
        sessions.take_from("t", "2-9").expect("taken");
        assert_eq!(served(), [true, false, false]);
    }

    #[test]
    fn the_reported_attempts_are_read_back() {
        let root = tempfile::tempdir().expect("a directory");
        let sessions = Sessions {
            directory: root.path().join("r"),
        };
        assert_eq!(sessions.reported(), Reported::new());
        let (one, two) = (Seen { run: 7, attempt: 2 }, Seen { run: 9, attempt: 1 });
        let jobs = BTreeSet::from(["tests".to_owned()]);
        let all = Reported::from([(one, None), (two, Some(jobs))]);
        sessions.keep_reported(&all).expect("a file");
        assert_eq!(sessions.reported(), all);
        let earlier = r#"[{"run":7,"attempt":2}]"#;
        sessions.write(REPORTED_FILE, earlier).expect("a file");
        assert_eq!(sessions.reported(), Reported::from([(one, None)]));
    }

    #[test]
    fn a_wait_ends_with_an_answer_to_act_on_or_its_time() {
        let entered = |entry| Entered {
            entry,
            run: None,
            commit: None,
            red_commits: Vec::new(),
            reds: Vec::new(),
            unread: None,
            claim: None,
            problem: None,
        };
        let asked = |answers: &[Option<Entry>], seconds| {
            let (count, slept) = (Cell::new(0), Cell::new(0));
            let again = || {
                let answer = answers[count.get()];
                count.set(count.get() + 1);
                answer.map(entered).ok_or_else(|| "no answer".to_owned())
            };
            let pause = |time: Duration| slept.set(slept.get() + time.as_secs());
            let last = wait(again, seconds, pause).map(|own| own.entry);
            (last.ok(), count.get(), slept.get())
        };
        let (claimed, green) = (Some(Entry::Claimed), Some(Entry::Green));
        assert_eq!(asked(&[claimed], 0), (claimed, 1, 0));
        assert_eq!(asked(&[claimed, None, green], 500), (green, 3, 120));
        assert_eq!(asked(&[claimed; 3], 90), (claimed, 3, 90));
        let mine = Some(Entry::Mine);
        assert_eq!(asked(&[mine], 500), (mine, 1, 0));
    }

    #[test]
    fn a_green_main_is_one_word_and_its_run() {
        let entered = Entered {
            entry: Entry::Green,
            run: Some(7),
            commit: None,
            red_commits: Vec::new(),
            reds: Vec::new(),
            unread: None,
            claim: None,
            problem: None,
        };
        assert_eq!(answer(&entered), "RED_MAIN=green\nRED_MAIN_RUN=7\n");
        let red = Entered {
            entry: Entry::Claimed,
            commit: Some("abc".to_owned()),
            red_commits: vec!["abc".to_owned(), "def".to_owned()],
            reds: vec![7, 9],
            unread: Some("no\nright".to_owned()),
            ..entered
        };
        let said = "RED_MAIN=claimed\nRED_MAIN_RUN=7\nRED_MAIN_COMMIT=abc\nRED_MAIN_RUNS=7,9\nRED_MAIN_COMMITS=abc,def\n";
        let text = answer(&red);
        assert!(text.starts_with(said), "{text}");
        assert!(text.contains("RED_MAIN_UNREAD=no"), "{text}");
        assert_eq!(text.lines().count(), 6, "{text}");
    }
}
