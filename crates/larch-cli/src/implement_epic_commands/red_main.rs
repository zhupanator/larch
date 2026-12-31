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
use std::collections::BTreeMap;

/// The projects whose repair the session gave up, one a line. The loop has a file
/// of this name too: its later sessions leave them alone until a person starts
/// or resumes it.
pub(super) const LEFT: &str = "red-main-left";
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
) -> Verb {
    // A run that winds down begins nothing.
    if run.exists("draining") {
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
    let left = left(run)?.to_ascii_lowercase();
    let projects: BTreeMap<String, &str> = table
        .steps
        .iter()
        .flat_map(|step| step.issue.iter().chain(&step.mr))
        .filter_map(|reference| project_of(reference))
        .map(|project| (project.to_ascii_lowercase(), project))
        .filter(|(name, _)| left.lines().all(|line| line.trim() != name))
        .collect();
    let mut lines = Vec::new();
    for project in projects.into_values() {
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
            Ok(own) => lines.extend(line(project, &own)),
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
