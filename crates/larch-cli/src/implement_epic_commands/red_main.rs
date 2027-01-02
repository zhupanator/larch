//! A red default branch in a run (#10291): one session repairs it, before the
//! project's other steps where the run finds it so at its start (#10622).

use super::{
    Outcome, Run, Verb,
    binding::is_gitlab,
    read_optional_file,
    recovering::{loop_of, run_name},
    session_requests::{RED_MAIN, red_project, requests_of},
    steps::log_anomaly,
    waitlist::add_row,
    write_atomic,
};
use crate::red_main_commands::{issues, withdraw_for_epic};
use larch_core::{
    implement_epic::{
        deciding, protocol,
        table::{WaitingKind, one_line, project_of},
    },
    private_atomic_write,
    red_main::{
        claim::{Claim, Repair},
        enter::{Entered, Entry},
    },
    sanitize_diagnostic_line,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// The projects whose repair the session gave up, one a line. The loop has a file
/// of this name too: its later sessions leave them alone until a person starts
/// or resumes it.
pub(super) const LEFT: &str = "red-main-left";
/// The repairs that the loop began, one a line: `<project> <issues> <request>
/// <state>` (#10634). A run without a loop keeps its own.
pub(super) const TRIES: &str = "red-main-tries";
/// How many repairs may fail before the session gives a project up.
pub(super) const MOST_TRIES: usize = 2;
/// Why the forge took no claim of a project, one a line. It never leaves the run's
/// directory: a forge's words about one project may not be for the epic's readers.
const REFUSED: &str = "red-main-refused";
/// What of a project's default branch couldn't be read, one a line. Private too.
const UNREAD: &str = "red-main-unread";

/// Why an emergency issue couldn't be written, one a line. Private too.
const UNFILED: &str = "red-main-issues-unwritten";
/// Why nobody knows whether a project at its limit is repaired, one a line.
/// Private too.
const ISSUES_UNREAD: &str = "red-main-issues-unread";

/// The repairs that their agents gave up, one a line: `<request> <why>`, in the loop's
/// directory as [`TRIES`]. Private: a reason may name what a security scan found.
const GAVE_UP: &str = "red-main-gave-up";

/// The answer of a `red-main` line for a repair that nobody has until this loop's pause
/// is over.
pub(super) const PAUSED: &str = "paused";

/// Whether an emergency issue of a project is open.
pub(super) type IsOpen<'a> = &'a dyn Fn(&str, u64) -> Result<bool, String>;
/// Whether the default branch of a project is green, by a look that claims nothing.
pub(super) type IsGreen<'a> = &'a dyn Fn(&str) -> Result<bool, String>;

/// Put a `red-main <project> <answer> <issues>` line for each red default
/// branch of the run's projects before the lines of `next`. Under the `session`
/// command, whose agent reads no standard error, there is a line too for a project
/// that can't be read, and `red-main unasked <why>` when `session`, the look for
/// the session's process, failed: nobody can claim a repair then.
///
/// # Errors
/// A state table that can't be read.
pub fn before_steps(
    run: &Run,
    mut next: Outcome,
    session: Result<(), String>,
    enter: &dyn Fn(&str) -> Result<Entered, String>,
    (is_open, is_green): (IsOpen<'_>, IsGreen<'_>),
) -> Verb {
    // A run that winds down begins nothing.
    if run.drains() {
        return Ok(next);
    }
    let is_driven = protocol::drives_session(run.protocol()?);
    if let Err(why) = session {
        if is_driven {
            next.lines.insert(0, format!("red-main unasked {why}"));
        } else {
            eprintln!("red-main not asked: {why}");
        }
        return Ok(next);
    }
    let table = run.table()?;
    // A forge takes a name in any case.
    let mut projects: BTreeMap<String, &str> = table
        .steps
        .iter()
        .flat_map(|step| step.issue.iter().chain(&step.mr))
        .filter_map(|reference| project_of(reference))
        .map(|project| (project.to_ascii_lowercase(), project))
        .collect();
    let end =
        |name: &str, project: &str, is_green: &dyn Fn() -> Result<bool, String>| match end_tries(
            run,
            name,
            &|issue| is_open(project, issue),
            is_green,
        )? {
            Some(why) if is_driven => tell_issues_unread(run, project, &why),
            Some(why) => {
                eprintln!("red-main {project}: the results of its repairs are unread: {why}");
                Ok(())
            }
            None => Ok::<_, String>(()),
        };
    // Before a claim that an error would leave behind.
    tries(run)?;
    let given_up = left(run)?.to_ascii_lowercase();
    for (name, project) in &projects {
        // One below the limit was given up for another reason.
        let is_left = given_up.lines().any(|line| line.trim() == name);
        if is_left && tries_of(run, name)? >= MOST_TRIES {
            // It may have been repaired since.
            end(name, project, &|| is_green(project))?;
        }
    }
    let given_up = left(run)?.to_ascii_lowercase();
    projects.retain(|name, _| given_up.lines().all(|line| line.trim() != name));
    let mut lines = Vec::new();
    for (name, project) in projects {
        let entered = enter(project);
        if let Ok(Entered {
            unread: Some(why), ..
        }) = &entered
            && is_driven
        {
            tell_unread(run, project, why)?;
        }
        match entered {
            // As where a project takes no ref but branches and tags. Said once,
            // and the run goes on without a claim.
            Ok(own) if own.entry == Entry::Refused && (is_driven || is_gitlab(&run.epic())) => {
                let why = sanitize_diagnostic_line(&own.problem.unwrap_or_default());
                let what =
                    format!("red-main {project} is red, and no session can claim its repair");
                if is_driven {
                    let what = format!("{what}: `{REFUSED}` of the run says why");
                    let instead = "nobody repairs it from here, and the run goes on";
                    tell_once(run, (REFUSED, project, &why), &what, instead)?;
                } else {
                    eprintln!("{what}: {why}");
                }
                let left = format!("{}{project}\n", run.read_kept(LEFT)?);
                run.write(LEFT, &left)?;
            }
            Ok(mut own) => {
                name_tries(run, &name, &issues(&own))?;
                if let (true, Entry::Mine, Some(why)) = (is_driven, own.entry, &own.problem) {
                    tell_unfiled(run, project, why)?;
                }
                if own.entry == Entry::Waiting {
                    if is_driven {
                        ask_approval(run, project, &own)?;
                    } else {
                        own.entry = Entry::Mine;
                    }
                }
                // This very look may have proved an earlier repair.
                match own.entry {
                    Entry::Green => {
                        end_closed_before(run, &name)?;
                        // What larch couldn't close or read, it closes or reads later.
                        let is_sure = own.problem.is_none() && own.unread.is_none();
                        end(&name, project, &|| Ok(is_sure))?;
                    }
                    // The owner of a claim is asked to go on also on a green branch.
                    _ if awaits_end(&own) => end(&name, project, &|| is_green(project))?,
                    _ => {}
                }
                lines.extend(line(project, &own));
            }
            Err(why) if is_driven => {
                lines.push(format!("red-main {project} unknown {}", one_line(&why)));
            }
            Err(why) => eprintln!("red-main {project} unknown: {why}"),
        }
    }
    next.lines.splice(0..0, lines);
    Ok(next)
}

/// What the session and the loop's earlier ones gave up.
///
/// # Errors
/// A record that can't be read or written.
pub(super) fn left(run: &Run) -> Result<String, String> {
    let own = run.read_kept(LEFT)?;
    let Some(file) = loop_of(run).map(|dir| dir.join(LEFT)) else {
        return Ok(own);
    };
    let known = read_optional_file(&file)?;
    let is_new = |line: &&str| known.lines().all(|one| one != *line);
    let all: Vec<&str> = known.lines().chain(own.lines().filter(is_new)).collect();
    let all = all.join("\n") + "\n";
    if all.len() > known.len() && !own.is_empty() {
        write_atomic(&file, &all)?;
    }
    Ok(all)
}

/// The file of the tries: the loop's, so that they count in its later sessions.
fn tries_file(run: &Run) -> PathBuf {
    loop_file(run, TRIES)
}

/// The file `name` of the run's loop, or of the run that has none.
pub(super) fn loop_file(run: &Run, name: &str) -> PathBuf {
    loop_of(run).unwrap_or_else(|| run.dir.clone()).join(name)
}

/// A line of [`TRIES`].
#[derive(Clone)]
struct Try {
    /// In small letters.
    project: String,
    /// The emergency issues of that moment, none where none could be filed.
    issues: Vec<u64>,
    /// The request, by a name that no other run has.
    name: String,
    state: TryState,
    /// When it was first seen over, in seconds since 1970, in any session.
    ended: Option<i64>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TryState {
    /// Its issues weren't all closed since.
    Failed,
    /// Its issues were closed: by larch for a repair that a green run proved, or
    /// by a person.
    Over,
    /// The branch was green at the limit, which a project gets once in a loop: the
    /// failure may come and go.
    Green,
}

impl TryState {
    /// Its word in the file.
    const WORDS: [(Self, &str); 3] = [
        (Self::Failed, "failed"),
        (Self::Over, "over"),
        (Self::Green, "green"),
    ];
}

/// What stands for the issues where there is none.
const NO_ISSUE: &str = "-";

/// The emergency issues `text` of a `red-main` line.
fn issues_in(text: &str) -> Option<Vec<u64>> {
    if text == NO_ISSUE {
        return Some(Vec::new());
    }
    let all = text.split(',').map(str::parse);
    all.collect::<Result<_, _>>().ok()
}

impl Try {
    fn parse(line: &str) -> Option<Self> {
        let (project, issues, name, state, ended) = match line.split(' ').collect::<Vec<_>>()[..] {
            [project, issues, name, state] => (project, issues, name, state, None),
            [project, issues, name, state, ended] => {
                (project, issues, name, state, Some(ended.parse().ok()?))
            }
            _ => return None,
        };
        let mut states = TryState::WORDS.iter();
        Some(Self {
            project: project.to_ascii_lowercase(),
            issues: issues_in(issues)?,
            name: name.to_owned(),
            state: states.find(|(_, word)| *word == state)?.0,
            ended,
        })
    }

    fn render(&self) -> String {
        let mut states = TryState::WORDS.iter();
        let state = states
            .find(|(state, _)| *state == self.state)
            .map_or("", |(_, word)| word);
        let issues: Vec<_> = self.issues.iter().map(u64::to_string).collect();
        let issues = if issues.is_empty() {
            NO_ISSUE.to_owned()
        } else {
            issues.join(",")
        };
        let ended = self.ended.map_or_else(String::new, |at| format!(" {at}"));
        format!("{} {issues} {} {state}{ended}\n", self.project, self.name)
    }

    fn is_of(&self, project: &str, state: TryState) -> bool {
        self.project == project && self.state == state
    }
}

/// The loop's tries. A line that says something else is an error: a guess could
/// repair without end, or never.
fn tries(run: &Run) -> Result<Vec<Try>, String> {
    let file = tries_file(run);
    let known = read_optional_file(&file)?;
    let parsed = known.lines().map(|line| {
        Try::parse(line).ok_or_else(|| format!("{}: unknown line: {line}", file.display()))
    });
    parsed.collect()
}

/// Write `all` in place of `before`, when it is something else.
fn save_tries(run: &Run, before: &[Try], all: &[Try]) -> Result<(), String> {
    let render = |tries: &[Try]| tries.iter().map(Try::render).collect::<String>();
    let next = render(all);
    if next == render(before) {
        return Ok(());
    }
    write_atomic(&tries_file(run), &next)
}

#[cfg(test)]
thread_local! {
    /// The time of a test's session, for the commands that it runs.
    pub static TEST_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// Whether the next repair of `project` with the emergency issues `issues` begins later,
/// as [`next_waits`] says.
///
/// # Errors
/// As [`next_waits`].
pub(super) fn pauses(run: &Run, project: &str, issues: &[String]) -> Result<bool, String> {
    let now = jiff::Timestamp::now().as_second();
    #[cfg(test)]
    let now = TEST_NOW.get().unwrap_or(now);
    let waits = next_waits(run, &project.to_ascii_lowercase(), &listed(issues), now)?;
    Ok(waits.is_some())
}

/// Take out of the merge queue what an agent of a run in `runs` submitted to repair a red
/// default branch. What may be there still, each with why.
pub(super) fn withdraw(epic: &str, runs: &[PathBuf]) -> Vec<String> {
    let mut left = Vec::new();
    let mut tell = |whose: &str, why: &str| {
        left.push(format!(
            "the merge queue, which may merge the repair of {whose}: {why}"
        ));
    };
    for run in runs {
        let projects = match requests_of(&run.join(RED_MAIN)) {
            Ok(requests) => requests.iter().map(red_project).collect::<BTreeSet<_>>(),
            Err(why) => {
                tell("a red default branch", &why);
                continue;
            }
        };
        for project in projects {
            if let Err(why) = withdraw_for_epic(&project, is_gitlab(epic), run) {
                tell(&format!("the red default branch of {project}"), &why);
            }
        }
    }
    left
}

/// How many repairs of `project`, named in small letters, failed or still work.
///
/// # Errors
/// Tries that can't be read.
pub(super) fn tries_of(run: &Run, project: &str) -> Result<usize, String> {
    let all = tries(run)?;
    let failed = all.iter().filter(|it| it.is_of(project, TryState::Failed));
    Ok(failed.count())
}

/// Why the next repair of `project` begins later than `now`, if it does. The project is
/// named in small letters, its emergency issues are `issues`, and no agent repairs it.
/// Each failure has tries of its own, and a try without an issue counts for each. The
/// pause counts from the last one's end, whichever session of the loop had it.
///
/// # Errors
/// Tries that can't be read or written.
pub(super) fn next_waits(
    run: &Run,
    project: &str,
    issues: &str,
    now: i64,
) -> Result<Option<String>, String> {
    let issues = issues_in(issues).ok_or_else(|| format!("no emergency issues: {issues}"))?;
    let before = tries(run)?;
    let mut all = before.clone();
    let failed = |it: &&mut Try| it.is_of(project, TryState::Failed);
    for it in all.iter_mut().filter(failed) {
        it.ended.get_or_insert(now);
    }
    save_tries(run, &before, &all)?;
    let of = |issue: Option<u64>| {
        let own = all.iter().filter(|it| it.is_of(project, TryState::Failed));
        own.filter(|it| {
            it.issues.is_empty() || issue.is_none_or(|issue| it.issues.contains(&issue))
        })
        .collect::<Vec<_>>()
    };
    let each = issues.iter().map(|issue| of(Some(*issue)));
    let least = each.min_by_key(Vec::len).unwrap_or_else(|| of(None));
    let gave_up = read_optional_file(&loop_file(run, GAVE_UP))?;
    let is_given_up = |name: &str| {
        let mut names = gave_up.lines().filter_map(|line| line.split(' ').next());
        names.any(|own| own == name)
    };
    let newest = least.iter().max_by_key(|it| it.ended);
    let is_given_up = newest.is_some_and(|it| is_given_up(&it.name));
    let count = least.len();
    let pause = deciding::pause(count.saturating_sub(MOST_TRIES));
    let ended = newest.and_then(|it| it.ended).unwrap_or(now);
    if now >= ended + pause || !(is_given_up || count >= MOST_TRIES) {
        return Ok(None);
    }
    Ok(Some(if is_given_up {
        format!("its agent gave it up, and `{GAVE_UP}` of the loop says why")
    } else {
        format!("red after {count} repairs")
    }))
}

/// Keep why the agent `repair` of the run in `dir` gave its repair up.
///
/// # Errors
/// The record can't be read or written.
pub fn note_given_up(dir: &Path, repair: &str, why: &str) -> Result<(), String> {
    let run = Run {
        dir: dir.to_owned(),
    };
    let number = repair.split('-').next().and_then(|own| own.parse().ok());
    let number = number.ok_or_else(|| format!("`{repair}` names no repair"))?;
    let file = loop_file(&run, GAVE_UP);
    let known = read_optional_file(&file)?;
    let why = sanitize_diagnostic_line(why);
    let name = name_of(&run, number);
    // One line for each, also after a try that was cut off.
    let others = known
        .lines()
        .filter(|line| line.split(' ').next() != Some(&*name));
    let own = format!("{name} {why}\n");
    let all = others.chain([own.as_str()]).collect::<Vec<_>>().join("\n");
    let place = file.parent().ok_or("the record has no directory")?;
    private_atomic_write(&file, &all, place).map_err(|error| error.to_string())
}

/// Note that the request `number` of this run repairs `project`, whose emergency
/// issues are `issues`. Noted again, it is still one try.
///
/// # Errors
/// A file that can't be read or written.
pub(super) fn note_try(
    run: &Run,
    (project, issues): (&str, &str),
    number: u32,
) -> Result<(), String> {
    let new = Try {
        project: project.to_ascii_lowercase(),
        issues: issues_in(issues).ok_or_else(|| format!("no emergency issues: {issues}"))?,
        name: name_of(run, number),
        state: TryState::Failed,
        ended: None,
    };
    let before = tries(run)?;
    let others = before.iter().filter(|it| it.name != new.name).cloned();
    let all: Vec<Try> = others.chain([new.clone()]).collect();
    save_tries(run, &before, &all)
}

/// Give the tries of `project`, named in small letters, that had no issue yet those
/// of the claim: a repairing agent files what the first look couldn't.
fn name_tries(run: &Run, project: &str, issues: &[String]) -> Result<(), String> {
    let issues = issues.iter().filter_map(|issue| issue.parse().ok());
    let issues: Vec<u64> = issues.collect();
    let before = tries(run)?;
    let mut all = before.clone();
    for it in &mut all {
        if it.is_of(project, TryState::Failed) && it.issues.is_empty() {
            it.issues.clone_from(&issues);
        }
    }
    save_tries(run, &before, &all)
}

/// Forget the try of the request `number` of this run, which no agent took.
///
/// # Errors
/// A file that can't be read or written.
pub(super) fn forget_try(run: &Run, number: u32) -> Result<(), String> {
    let name = name_of(run, number);
    let before = tries(run)?;
    let others = before.iter().filter(|it| it.name != name).cloned();
    save_tries(run, &before, &others.collect::<Vec<_>>())
}

/// A request's name that no other run of the loop has: a session can have two runs.
fn name_of(run: &Run, number: u32) -> String {
    let own = run_name(&run.dir);
    format!("{}/{number}", own.replace(char::is_whitespace, "_"))
}

/// The closed issues that ended tries of `project` already.
fn spent(all: &[Try], project: &str) -> Vec<u64> {
    let over = all.iter().filter(|it| it.is_of(project, TryState::Over));
    over.flat_map(|it| it.issues.clone()).collect()
}

/// End the tries of `project`, named in small letters, whose issues are all closed,
/// and take the project up again when its limit isn't reached without them.
///
/// Each issue ends tries once, and so does a green branch in a loop. So one that is
/// closed while its failure goes on, or a failure that comes and goes, gives two more
/// tries, not tries without end.
///
/// Returns why something of the forge is unread. What it concerns still counts.
///
/// # Errors
/// A file that can't be read or written.
fn end_tries(
    run: &Run,
    project: &str,
    is_open: &dyn Fn(u64) -> Result<bool, String>,
    is_green: &dyn Fn() -> Result<bool, String>,
) -> Result<Option<String>, String> {
    let before = tries(run)?;
    let spent = spent(&before, project);
    let mut unread = None;
    let mut open = BTreeMap::new();
    let mut all = before.clone();
    for it in all
        .iter_mut()
        .filter(|it| it.is_of(project, TryState::Failed))
    {
        // No issue can end it, or end it again.
        if it.issues.iter().all(|issue| spent.contains(issue)) {
            continue;
        }
        let mut all_closed = true;
        for issue in &it.issues {
            all_closed &= !*open.entry(*issue).or_insert_with(|| {
                is_open(*issue).unwrap_or_else(|why| {
                    unread = Some(why);
                    true
                })
            });
        }
        if all_closed {
            it.state = TryState::Over;
        }
    }
    let failed = |all: &[Try]| {
        let failed = all.iter();
        let failed = failed.filter(|it| it.is_of(project, TryState::Failed));
        failed.count()
    };
    let had_green = all.iter().any(|it| it.is_of(project, TryState::Green));
    let mut ends_green = || {
        is_green().unwrap_or_else(|why| {
            unread = Some(why);
            false
        })
    };
    if failed(&all) >= MOST_TRIES && !had_green && ends_green() {
        for it in &mut all {
            if it.is_of(project, TryState::Failed) {
                it.state = TryState::Green;
            }
        }
    }
    if failed(&all) < MOST_TRIES {
        // First, for a stop in between only counts the tries again.
        take_up(run, project)?;
    }
    save_tries(run, &before, &all)?;
    Ok(unread)
}

/// End the tries of `project`, named in small letters, whose issues had all ended
/// tries before: its branch is green, and larch can't close them again.
fn end_closed_before(run: &Run, project: &str) -> Result<(), String> {
    let before = tries(run)?;
    let spent = spent(&before, project);
    let mut all = before.clone();
    for it in &mut all {
        let is_it = it.is_of(project, TryState::Failed);
        let known = it.issues.iter().all(|issue| spent.contains(issue));
        if is_it && known && !it.issues.is_empty() {
            it.state = TryState::Over;
        }
    }
    save_tries(run, &before, &all)
}

/// Take `project` out of what was given up.
fn take_up(run: &Run, project: &str) -> Result<(), String> {
    let mut files = vec![run.dir.join(LEFT)];
    files.extend(loop_of(run).map(|dir| dir.join(LEFT)));
    for file in files {
        let known = read_optional_file(&file)?;
        let is_other = |line: &&str| !line.trim().eq_ignore_ascii_case(project);
        let next: String = known
            .lines()
            .filter(is_other)
            .flat_map(|line| [line, "\n"])
            .collect();
        if next != known {
            write_atomic(&file, &next)?;
        }
    }
    Ok(())
}

/// Say `what` once in the run, and `why` in the file `name` of the run, for this
/// account alone. A start that was cut short in between does the rest.
fn tell_once(
    run: &Run,
    (name, project, why): (&str, &str, &str),
    what: &str,
    instead: &str,
) -> Result<(), String> {
    if run.read_kept("anomalies.md")?.contains(what) {
        return Ok(());
    }
    let known = run.read(name);
    let mut of = known.lines().map(|line| line.split(' ').next());
    if !of.any(|own| own == Some(project)) {
        let all = format!("{known}{project} {why}\n");
        private_atomic_write(&run.dir.join(name), &all, &run.dir)
            .map_err(|error| error.to_string())?;
    }
    log_anomaly(run, what, "`next`", instead, "- no bug of larch reported").map(|_| ())
}

/// Say once in the run that nobody knows whether something of `project` is red.
fn tell_unread(run: &Run, project: &str, why: &str) -> Result<(), String> {
    let what = format!(
        "not all that a merge starts in {project} can be read, so nobody knows whether it is red: `{UNREAD}` of the run says why"
    );
    let why = sanitize_diagnostic_line(why);
    let instead = "the run goes on by what can be read";
    tell_once(run, (UNREAD, project, &why), &what, instead)
}

/// Say once in the run that an emergency issue of `project` isn't up to date. Each look
/// tries again, and the repair goes on without it.
fn tell_unfiled(run: &Run, project: &str, why: &str) -> Result<(), String> {
    let what = format!(
        "the emergency issue of {project} can't be written, so others may not see that its red default branch is repaired: `{UNFILED}` of the run says why"
    );
    let why = sanitize_diagnostic_line(why);
    let instead = "the repair goes on, and each look tries the issue again";
    tell_once(run, (UNFILED, project, &why), &what, instead)
}

/// Say once in the run that what ends the tries of `project` is unread.
fn tell_issues_unread(run: &Run, project: &str, why: &str) -> Result<(), String> {
    let what = format!(
        "nobody knows whether {project} is repaired after the tries of this loop: `{ISSUES_UNREAD}` of the run says why"
    );
    let why = sanitize_diagnostic_line(why);
    let instead = "its repairs still count as failed";
    tell_once(run, (ISSUES_UNREAD, project, &why), &what, instead)
}

/// Ask a person once for the approval that the repair of `project` owes. No step waits
/// for it, and no other agent repairs meanwhile.
fn ask_approval(run: &Run, project: &str, own: &Entered) -> Result<(), String> {
    let Some(change) = own.change() else {
        return Ok(());
    };
    let separator = if is_gitlab(&run.epic()) { '!' } else { '#' };
    let reference = format!("{project}{separator}{}", change.number);
    let why = "the repair of the red default branch is ready, and owes a person's approval";
    add_row(run, WaitingKind::Approval, &reference, &[], why).map(drop)
}

fn line(project: &str, own: &Entered) -> Option<String> {
    let is_red = matches!(
        own.entry,
        Entry::Mine | Entry::Waiting | Entry::Claimed | Entry::Retrying | Entry::Refused
    );
    let issues = listed(&issues(own));
    let answer = if is_paused(own) {
        PAUSED
    } else {
        own.entry.as_str()
    };
    is_red.then(|| format!("red-main {project} {answer} {issues}"))
}

/// `issues` as a line has them.
fn listed(issues: &[String]) -> String {
    if issues.is_empty() {
        NO_ISSUE.to_owned()
    } else {
        issues.join(",")
    }
}

/// Whether the tries of the project can have ended although its branch isn't green yet.
fn awaits_end(own: &Entered) -> bool {
    own.entry == Entry::Mine || is_paused(own)
}

/// Whether the branch is red and no session has the repair: this one begins the next
/// later.
fn is_paused(own: &Entered) -> bool {
    let is_free = |claim: &Claim| {
        claim.owner.is_none() && matches!(claim.repair, Repair::Working | Repair::Waiting { .. })
    };
    own.entry == Entry::Claimed && own.claim.as_ref().is_some_and(is_free)
}
