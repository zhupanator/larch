//! A red default branch in a run (#10291): one session repairs it, before the
//! project's other steps where the run finds it so at its start (#10622).

use super::{
    Outcome, Run, Verb, binding::is_gitlab, read_optional_file, recovering::loop_of,
    steps::log_anomaly, write_atomic,
};
use crate::red_main_commands::issues;
use larch_core::{
    implement_epic::{
        protocol,
        table::{one_line, project_of},
    },
    private_atomic_write,
    red_main::enter::{Entered, Entry},
    sanitize_diagnostic_line,
};
use std::{collections::BTreeMap, path::PathBuf};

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

/// Why nobody knows whether a project at its limit is repaired, one a line.
/// Private too.
const ISSUES_UNREAD: &str = "red-main-issues-unread";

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
                let left = format!("{}{project}\n", run.read(LEFT));
                run.write(LEFT, &left)?;
            }
            Ok(own) => {
                name_tries(run, &name, &issues(&own))?;
                // This very look may have proved an earlier repair.
                match own.entry {
                    Entry::Green => {
                        end_closed_before(run, &name)?;
                        // What larch couldn't close or read, it closes or reads later.
                        let is_sure = own.problem.is_none() && own.unread.is_none();
                        end(&name, project, &|| Ok(is_sure))?;
                    }
                    // The owner of a claim is asked to go on also on a green branch.
                    Entry::Mine => end(&name, project, &|| is_green(project))?,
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
fn left(run: &Run) -> Result<String, String> {
    let own = run.read(LEFT);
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
    loop_of(run).unwrap_or_else(|| run.dir.clone()).join(TRIES)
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
        let [project, issues, name, state] = line.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        let mut states = TryState::WORDS.iter();
        Some(Self {
            project: project.to_ascii_lowercase(),
            issues: issues_in(issues)?,
            name: name.to_owned(),
            state: states.find(|(_, word)| *word == state)?.0,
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
        format!("{} {issues} {} {state}\n", self.project, self.name)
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

/// How many repairs of `project`, named in small letters, failed or still work.
///
/// # Errors
/// Tries that can't be read.
pub(super) fn tries_of(run: &Run, project: &str) -> Result<usize, String> {
    let all = tries(run)?;
    let failed = all.iter().filter(|it| it.is_of(project, TryState::Failed));
    Ok(failed.count())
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
    let own = run.dir.file_name().unwrap_or_default().to_string_lossy();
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

/// Say once in the run that what ends the tries of `project` is unread.
fn tell_issues_unread(run: &Run, project: &str, why: &str) -> Result<(), String> {
    let what = format!(
        "nobody knows whether {project} is repaired after the tries of this loop: `{ISSUES_UNREAD}` of the run says why"
    );
    let why = sanitize_diagnostic_line(why);
    let instead = "its repairs still count as failed";
    tell_once(run, (ISSUES_UNREAD, project, &why), &what, instead)
}

fn line(project: &str, own: &Entered) -> Option<String> {
    let is_red = matches!(
        own.entry,
        Entry::Mine | Entry::Claimed | Entry::Retrying | Entry::Refused
    );
    let mut issues = issues(own).join(",");
    if issues.is_empty() {
        NO_ISSUE.clone_into(&mut issues);
    }
    is_red.then(|| format!("red-main {project} {} {issues}", own.entry.as_str()))
}
