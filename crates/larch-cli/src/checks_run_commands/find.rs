//! `checks find`: the record of one launch, by all that was given to it.

use super::{
    Asked, LOCK_FILE, RunArguments, asked, emit, numbered, open_file, start_of, state_of, told,
};
use larch_core::checked_run::{CheckState, EXIT_AMBIGUOUS, EXIT_NO_RECORD, about, several};
use std::{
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

/// The records of the launch asked for or, when it has no name, of every launch
/// of the same check. One that can't be read may be among them, so it is an
/// error and no absence.
fn matching(Asked { start, checks, .. }: &Asked) -> Result<Vec<PathBuf>, String> {
    let failed = |place: &Path, error: io::Error| format!("{}: {error}", place.display());
    let starting = match open_file(&checks.join(LOCK_FILE)) {
        Ok(starting) => starting,
        // No check was ever started here.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(checks, error)),
    };
    // While this is held no check is half recorded.
    starting.lock().map_err(|error| failed(checks, error))?;
    let mut matching = Vec::new();
    for (_, directory) in numbered(checks).map_err(|error| failed(checks, error))? {
        let earlier = match start_of(&directory) {
            Ok(earlier) => earlier,
            // The start comes before the check, so none was started here.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(&directory, error)),
        };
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
