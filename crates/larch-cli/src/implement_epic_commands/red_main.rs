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
/// The state of a try whose issues weren't all closed since.
const FAILED: &str = "failed";
/// That of one whose issues were closed: by larch for a repair that a green run
/// proved, or by a person.
const OVER: &str = "over";
/// Why the forge took no claim of a project, one a line. It never leaves the run's
/// directory: a forge's words about one project may not be for the epic's readers.
const REFUSED: &str = "red-main-refused";
/// What of a project's default branch couldn't be read, one a line. Private too.
const UNREAD: &str = "red-main-unread";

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
    is_open: &dyn Fn(&str, u64) -> Result<bool, String>,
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
    // What is at its limit may have been repaired since.
    let end = |name: &str, project: &str| {
        if tries_of(run, name)? < MOST_TRIES {
            return Ok(());
        }
        match end_tries(run, name, &|issue| is_open(project, issue)) {
            Err(why) if is_driven => tell_unread(run, project, &why),
            _ => Ok::<_, String>(()),
        }
    };
    let given_up = left(run)?.to_ascii_lowercase();
    for (name, project) in &projects {
        if given_up.lines().any(|line| line.trim() == name) {
            end(name, project)?;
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
                match own.entry {
                    Entry::Green => end_unfiled(run, &name)?,
                    // This very look may have proved an earlier repair.
                    Entry::Mine => end(&name, project)?,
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

/// The project in small letters, the issues and the state of a try.
fn of_try(line: &str) -> Option<(String, &str, &str)> {
    let [project, issues, _, state] = line.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    Some((project.to_ascii_lowercase(), issues, state))
}

/// How many repairs of `project`, named in small letters, failed or still work.
///
/// # Errors
/// Tries that can't be read.
pub(super) fn tries_of(run: &Run, project: &str) -> Result<usize, String> {
    let file = tries_file(run);
    let mut count = 0;
    for line in read_optional_file(&file)?.lines() {
        // A guess could repair without end, or never.
        let (of, _, state) =
            of_try(line).ok_or_else(|| format!("{}: unknown line: {line}", file.display()))?;
        count += usize::from(of == project && state == FAILED);
    }
    Ok(count)
}

/// Note that the request `number` of this session repairs `project`, whose
/// emergency issues are `issues`.
///
/// # Errors
/// A file that can't be written.
pub(super) fn note_try(
    run: &Run,
    (project, issues): (&str, &str),
    number: u32,
) -> Result<(), String> {
    let (file, name) = (tries_file(run), name_of(run, number));
    let known = read_optional_file(&file)?;
    write_atomic(
        &file,
        &format!("{known}{project} {issues} {name} {FAILED}\n"),
    )
}

/// Forget the try of the request `number` of this session, which no agent took.
///
/// # Errors
/// A file that can't be written.
pub(super) fn forget_try(run: &Run, number: u32) -> Result<(), String> {
    let name = name_of(run, number);
    change_tries(run, |line| {
        (line.split(' ').nth(2) != Some(name.as_str())).then(|| line.to_owned())
    })
}

/// A request's name that no other session of the loop has.
fn name_of(run: &Run, number: u32) -> String {
    format!("{}/{number}", run.session().1)
}

/// Write the tries again, each as `change` returns it, without those it drops.
fn change_tries(run: &Run, change: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let file = tries_file(run);
    let known = read_optional_file(&file)?;
    let next: String = known
        .lines()
        .filter_map(change)
        .map(|line| line + "\n")
        .collect();
    if next == known {
        return Ok(());
    }
    write_atomic(&file, &next)
}

fn over(line: &str) -> String {
    let kept = line.strip_suffix(FAILED).unwrap_or(line);
    format!("{kept}{OVER}")
}

/// End the tries of `project`, named in small letters, whose issues are all closed,
/// and take the project up again when its limit isn't reached without them.
///
/// Each issue ends tries once. So one that is closed while its failure goes on
/// gives two more tries, not tries without end.
fn end_tries(
    run: &Run,
    project: &str,
    is_open: &dyn Fn(u64) -> Result<bool, String>,
) -> Result<(), String> {
    let known = read_optional_file(&tries_file(run))?;
    let of_it = |wanted: &'static str| {
        let all = known.lines().filter_map(of_try);
        all.filter(move |(of, _, state)| of == project && *state == wanted)
            .map(|(_, issues, _)| issues)
    };
    let spent: Vec<&str> = of_it(OVER).flat_map(|issues| issues.split(',')).collect();
    let mut closed = Vec::new();
    for issues in of_it(FAILED) {
        let is_new = issues.split(',').any(|issue| !spent.contains(&issue));
        if closed.contains(&issues) || !is_new {
            continue;
        }
        let mut all_closed = true;
        for issue in issues.split(',') {
            // One that has no issue ends with a green branch.
            let open = issue.parse().map_or(Ok(true), is_open)?;
            all_closed &= !open;
        }
        if all_closed {
            closed.push(issues);
        }
    }
    let failed = of_it(FAILED).filter(|issues| !closed.contains(issues));
    if failed.count() < MOST_TRIES {
        // First, for a stop in between only counts the tries again.
        take_up(run, project)?;
    }
    change_tries(run, |line| {
        let ends = of_try(line).is_some_and(|(of, issues, state)| {
            of == project && state == FAILED && closed.contains(&issues)
        });
        Some(if ends { over(line) } else { line.to_owned() })
    })
}

/// End the tries of `project`, named in small letters, that had no issue: its
/// branch is green.
fn end_unfiled(run: &Run, project: &str) -> Result<(), String> {
    change_tries(run, |line| {
        let ends = of_try(line)
            .is_some_and(|(of, issues, state)| of == project && issues == "-" && state == FAILED);
        Some(if ends { over(line) } else { line.to_owned() })
    })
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

fn line(project: &str, own: &Entered) -> Option<String> {
    let is_red = matches!(
        own.entry,
        Entry::Mine | Entry::Claimed | Entry::Retrying | Entry::Refused
    );
    let mut issues = issues(own).join(",");
    if issues.is_empty() {
        "-".clone_into(&mut issues);
    }
    is_red.then(|| format!("red-main {project} {} {issues}", own.entry.as_str()))
}
