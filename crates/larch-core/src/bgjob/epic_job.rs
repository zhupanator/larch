//! Which jobs are an epic's landings and reviewer calls, and the time their
//! stops give them (#9775).

use super::RegistryEntry;
use std::{env, path::Path, time::Duration};

/// The seconds an epic job has between its TERM and the KILL of what is left.
const EPIC_STOP_GRACE_S: f64 = 60.0;
/// The time every other job has between its TERM and the KILL.
pub const ORDINARY_STOP_GRACE: Duration = crate::TERMINATE_ESCALATION_SLEEP;
/// A test's shorter grace.
pub const ENV_TEST_STOP_GRACE_S: &str = "LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S";

/// The grace of an epic job's stop, `raw` a test's override or empty.
///
/// # Errors
///
/// Refuses a malformed override.
pub fn epic_stop_grace(raw: &str) -> Result<Duration, String> {
    crate::parse_timing_override(
        raw,
        ENV_TEST_STOP_GRACE_S,
        EPIC_STOP_GRACE_S,
        "implement-epic stop grace",
    )
    .map(Duration::from_secs_f64)
    .map_err(|error| error.to_string())
}

/// [`epic_stop_grace`] with the override of this process's environment.
///
/// # Errors
///
/// Refuses a malformed override.
pub fn epic_stop_grace_from_env() -> Result<Duration, String> {
    epic_stop_grace(&env::var(ENV_TEST_STOP_GRACE_S).unwrap_or_default())
}

/// Whether `command` runs larch's own entry point on an epic landing or a
/// reviewer call. The same words as another program's data do not count.
#[must_use]
pub fn is_epic_command(command: &[String]) -> bool {
    let [program, domain, verb, ..] = command else {
        return false;
    };
    is_larch(program) && domain == "implement-epic" && is_epic_verb(verb)
}

fn is_larch(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|name| name == "larch.sh" || name == "larch")
}

fn is_epic_verb(verb: &str) -> bool {
    matches!(
        verb,
        "advance" | "land" | "review-cli" | "review-first" | "review-panel" | "sort-findings"
    )
}

/// The grace a stop gives the whole job of `entry`: the recorded one, or for
/// an epic job of a larch that recorded none the usual one. `None` for every
/// other job.
///
/// # Errors
///
/// Refuses a malformed test override.
pub fn entry_stop_grace(entry: &RegistryEntry) -> Result<Option<Duration>, String> {
    if let Some(grace) = entry.teardown_grace_ms {
        return Ok(Some(Duration::from_millis(grace)));
    }
    if is_epic_worker(&entry.child.command_signature) {
        return epic_stop_grace_from_env().map(Some);
    }
    Ok(None)
}

/// The `implement-epic` verb that the job of `entry` runs, by its recorded
/// command; `None` for a job that is no epic job.
#[must_use]
pub fn entry_epic_verb(entry: &RegistryEntry) -> Option<&str> {
    worker_verb(&entry.child.command_signature)
}

fn is_epic_worker(signature: &str) -> bool {
    worker_verb(signature).is_some()
}

/// The verb of the epic job that a worker's recorded command line,
/// `<larch> bgjob start <command>`, runs. Its words are parted by spaces alone,
/// so what stands before the verb may be a program with a space in its path or
/// another program with arguments. It is the second only when a file shows it:
/// a path an upgrade removed can't be told, and then the job has an epic job's
/// stop.
fn worker_verb(signature: &str) -> Option<&str> {
    let (_, command) = signature.split_once(" bgjob start ")?;
    let (program, arguments) = command.split_once(" implement-epic ")?;
    let verb = arguments
        .split(' ')
        .next()
        .filter(|verb| is_epic_verb(verb))?;
    (is_larch(program) && (Path::new(program).is_file() || !is_program_with_arguments(program)))
        .then_some(verb)
}

/// Whether a part of `text` before one of its spaces is a program's file.
fn is_program_with_arguments(text: &str) -> bool {
    text.match_indices(' ')
        .any(|(end, _)| Path::new(&text[..end]).is_file())
}

#[cfg(test)]
mod tests {
    use super::{is_epic_command, is_epic_worker, worker_verb};

    #[test]
    fn only_larch_on_a_landing_or_a_reviewer_call_is_an_epic_job() {
        for (command, epic) in [
            ("/p/scripts/larch.sh implement-epic land --run r", true),
            ("/p/bin/larch implement-epic review-cli --run r", true),
            ("/p/bin/larch implement-epic review-panel --run r", true),
            ("/p/bin/larch implement-epic sort-findings --run r", true),
            ("/p/scripts/larch.sh implement-epic record --run r", false),
            ("/p/scripts/larch.sh bgjob wait implement-epic land", false),
            ("/bin/sh -c true implement-epic land", false),
            ("/bin/sh -c /p/larch.sh implement-epic land", false),
            ("/bin/echo implement-epic land", false),
            ("larch.sh", false),
        ] {
            let words: Vec<String> = command.split(' ').map(str::to_owned).collect();
            assert_eq!(is_epic_command(&words), epic, "{command}");
            let worker = format!("/p/bin/larch bgjob start {command}");
            assert_eq!(is_epic_worker(&worker), epic, "{worker}");
            let verb = epic.then(|| words[2].as_str());
            assert_eq!(worker_verb(&worker), verb, "{worker}");
        }
        assert!(!is_epic_worker("/p/larch.sh implement-epic land"));
    }

    #[test]
    fn an_older_worker_under_a_path_with_a_space_is_known_without_its_file() {
        let root = tempfile::tempdir().expect("root");
        let program = root.path().join("a b/larch.sh");
        let worker = format!(
            "larch bgjob start {} implement-epic land --run r",
            program.display()
        );
        assert!(is_epic_worker(&worker), "the upgrade removed the path");
        std::fs::create_dir(root.path().join("a b")).expect("directory");
        std::fs::write(&program, "").expect("program");
        assert!(is_epic_worker(&worker));
    }
}
