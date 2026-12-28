//! What `wait` says of a step's job (#10050): one line with its state, name,
//! exit status and seconds, then the job's own output, so that nobody reads
//! the job's files again. `bgjob wait` keeps its own output; this reads it,
//! and the result file behind it.
//!
//! Six states: `done`, `failed`, `stopped`, `running`, `lost` and
//! `unreadable`, each with an exit code of its own.

use super::Outcome;
use larch_adapters::bgjob_recovery::read_completed_result;
use larch_core::{BGJOB_RC_ORPHANED, BGJOB_RC_STOPPED, BGJOB_RC_TIMEOUT, KvDocument, ParseOptions};
use std::{fs, path::Path};

/// Exit codes other than 0 (`done`) and 1 (a refusal).
pub(super) const EXIT_FAILED: u8 = 2;
pub(super) const EXIT_RUNNING: u8 = 3;
pub(super) const EXIT_STOPPED: u8 = 4;
pub(super) const EXIT_LOST: u8 = 5;
pub(super) const EXIT_UNREADABLE: u8 = 6;

/// Most bytes of a log an answer holds, in whole lines from its end.
const LOG_BYTES: usize = 8_000;

/// The keys of `bgjob wait`'s output the first line stands for.
const TOLD: [&str; 5] = [
    "BGJOB_STATUS",
    "BGJOB_RC",
    "BGJOB_ELAPSED_S",
    "ELAPSED_S",
    "STEP",
];

fn value<'a>(rows: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    rows.iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value)
}

/// The end of the log at `path`, its whole last lines, headed by what was
/// left out; nothing for an empty or missing one.
fn log_end(path: &Path) -> Vec<String> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Vec::new();
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return vec![format!("unread {}: {error}", path.display())],
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let mut size = 0;
    let kept = lines
        .iter()
        .rev()
        .take_while(|line| {
            let first = size == 0;
            size += line.len() + 1;
            first || size <= LOG_BYTES
        })
        .count();
    let left = lines.len() - kept;
    let mut end = Vec::new();
    if left > 0 {
        end.push(format!("({left} earlier lines in {})", path.display()));
    }
    end.extend(lines[left..].iter().map(|line| (*line).to_owned()));
    end
}

/// The answer to a wait for `job` of the step directory `dir`, from what
/// `bgjob wait` printed and exited with.
pub(super) fn answer(dir: &Path, job: &str, (output, code): (&str, u8)) -> Outcome {
    let document = KvDocument::parse(output, ParseOptions::legacy())
        .expect("the legacy parser rejects nothing");
    let rows: Vec<(&str, &str)> = document
        .rows()
        .iter()
        .map(|row| (row.key(), row.value()))
        .collect();
    let logs = dir.join("bgjob");
    let result = logs.join(format!("{job}.result.env"));
    let status = value(&rows, "BGJOB_STATUS").unwrap_or_default();
    let rc = value(&rows, "BGJOB_RC").unwrap_or_default();
    let seconds = value(&rows, "BGJOB_ELAPSED_S").unwrap_or_default();
    let known = rc.parse::<i32>().is_ok()
        || [BGJOB_RC_TIMEOUT, BGJOB_RC_ORPHANED, BGJOB_RC_STOPPED].contains(&rc);
    let timed = seconds.parse::<u64>().is_ok() && value(&rows, "STEP") == Some(job);
    let ended = format!("{job} rc {rc} {seconds} s");
    let (first, code) = match status {
        _ if code != 0 => (format!("unreadable {job}"), EXIT_UNREADABLE),
        "WAIT" => (
            format!(
                "running {job} {} s",
                value(&rows, "ELAPSED_S").unwrap_or("0")
            ),
            EXIT_RUNNING,
        ),
        "DONE" if !known || !timed => (
            format!("unreadable {job}: {} is damaged", result.display()),
            EXIT_UNREADABLE,
        ),
        "DONE" if rc == "0" => (format!("done {ended}"), 0),
        "DONE" if rc == BGJOB_RC_STOPPED => (format!("stopped {ended}"), EXIT_STOPPED),
        "DONE" if rc == BGJOB_RC_ORPHANED => (format!("lost {ended}"), EXIT_LOST),
        "DONE" => (format!("failed {ended}"), EXIT_FAILED),
        // With its process gone, a result file that is there and says
        // nothing is a damaged one, not a missing one.
        _ if fs::symlink_metadata(&result).is_ok()
            && read_completed_result(dir, &result, job).is_none() =>
        {
            (
                format!("unreadable {job}: {} is damaged", result.display()),
                EXIT_UNREADABLE,
            )
        }
        "DEAD" => (format!("lost {job}"), EXIT_LOST),
        _ => (format!("unreadable {job}"), EXIT_UNREADABLE),
    };
    let mut lines = vec![first];
    lines.extend(
        rows.iter()
            .filter(|(key, value)| !TOLD.contains(key) && !value.is_empty())
            .map(|(key, value)| format!("{key}={value}")),
    );
    if code != EXIT_RUNNING {
        let errors = logs.join(format!("{job}.stderr.log"));
        lines.extend(log_end(&logs.join(format!("{job}.stdout.log"))));
        let said = log_end(&errors);
        if !said.is_empty() {
            lines.push(format!("stderr {}", errors.display()));
        }
        if code != 0 {
            lines.extend(said);
        }
    }
    Outcome::with_code(lines, code)
}
