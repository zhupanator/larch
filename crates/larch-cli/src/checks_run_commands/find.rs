//! `checks find`: the record of one launch, by all that was given to it.

use super::{
    Asked, LOCK_FILE, RunArguments, asked, emit, numbered, open_file, start_of, state_of, told,
};
use larch_core::checked_run::{
    CheckStart, CheckState, EXIT_AMBIGUOUS, EXIT_NO_RECORD, about, several,
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// `checks find`: which record is of the `checks run` with these arguments.
pub fn find(arguments: &RunArguments) -> ExitCode {
    match found(arguments) {
        Ok((text, exit)) if emit(&text) => ExitCode::from(exit),
        Ok(_) => ExitCode::FAILURE,
        Err(why) => {
            eprintln!("checks find: nothing can be told: {}", told(&why));
            ExitCode::FAILURE
        }
    }
}

/// The answer and exit status of `checks find`. Changes nothing.
pub(super) fn found(arguments: &RunArguments) -> Result<(String, u8), String> {
    let asked = asked(arguments).map_err(|refusal| refusal.why)?;
    let mut records: Vec<(CheckState, String)> = Vec::new();
    for directory in matching(&asked)?.iter().rev() {
        records.push((state_of(directory)?, directory.display().to_string()));
    }
    Ok(match records.as_slice() {
        [] => (
            "no record of this launch: larch has started no such check\n".to_owned(),
            EXIT_NO_RECORD,
        ),
        [(state, directory)] => (about(state, directory), 0),
        _ => (several(&records), EXIT_AMBIGUOUS),
    })
}

/// The last check started of each command in each place of its checkout, by the
/// records in `checks`: its words, and what is told of it unless it is shown to
/// have succeeded. Changes nothing.
///
/// # Errors
/// Names a record that can't be read: it may be the last one of its command.
pub fn last_of_each(checks: &Path) -> Result<Vec<(String, Option<String>)>, String> {
    let mut last: BTreeMap<(Vec<String>, PathBuf), PathBuf> = BTreeMap::new();
    for (start, directory) in launches(checks)? {
        // A successor's clone is another checkout of the same step.
        let place = Path::new(&start.working_directory);
        let place = place.strip_prefix(&start.repo_root).unwrap_or(place);
        last.insert((start.command, place.to_owned()), directory);
    }
    last.into_iter()
        .map(|((command, _), directory)| {
            let state = state_of(&directory)?;
            let passed = matches!(&state, CheckState::Ended(end) if end.verdict.is_success());
            let told = about(&state, &directory.display().to_string());
            let told: Vec<&str> = (told.lines())
                .take_while(|line| !line.starts_with("started "))
                .collect();
            let told = told.join("; ");
            Ok((command.join(" "), (!passed).then_some(told)))
        })
        .collect()
}

/// The records of the launch asked for or, when it has no name, of every launch
/// of the same check. One that can't be read may be among them, so it is an
/// error and no absence.
fn matching(Asked { start, place, .. }: &Asked) -> Result<Vec<PathBuf>, String> {
    let mut matching = Vec::new();
    for (earlier, directory) in launches(&place.checks)? {
        let same = start.is_same_check(&earlier);
        if start.launch.is_none() && same {
            matching.push(directory);
        } else if start.launch.is_some() && start.launch == earlier.launch {
            if !same {
                return Err(format!(
                    "that launch was of another check ({})",
                    directory.display()
                ));
            }
            matching.push(directory);
        }
    }
    Ok(matching)
}

/// Each check started in `checks`, in order, and its record's directory.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn launches(checks: &Path) -> Result<Vec<(CheckStart, PathBuf)>, String> {
    let failed = |place: &Path, error: io::Error| format!("{}: {error}", place.display());
    let starting = match open_file(&checks.join(LOCK_FILE)) {
        Ok(starting) => starting,
        // No check was ever started here.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(checks, error)),
    };
    // While this is held no check is half recorded.
    starting.lock().map_err(|error| failed(checks, error))?;
    let mut launches = Vec::new();
    for (_, directory) in numbered(checks).map_err(|error| failed(checks, error))? {
        match start_of(&directory) {
            Ok(start) => launches.push((start, directory)),
            // The start comes before the check, so none was started here.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&directory, error)),
        }
    }
    Ok(launches)
}
