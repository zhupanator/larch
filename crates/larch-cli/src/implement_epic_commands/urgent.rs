//! `/implement-epic --asap` (#10413): every check of the run is urgent in the
//! queue of a repository that has one.

use super::{Run, ledger::RUN_TSV, write_atomic};
use std::{fs, path::Path};

/// The file of the loop directory that says so, for all its sessions.
const URGENT: &str = "asap";
const PART: &str = "
**Urgent checks.** The operator started this run with `--asap`. `checks run` marks its checks as urgent by itself. Run each other check that waits in a queue of the repository in its class for urgent work, as the repository's rules name it. Mark nothing else.
";

/// Note it for the loop that `loop-start` answered with `lines`.
///
/// # Errors
/// Names the file that can't be written.
pub fn note(lines: &[String]) -> Result<(), String> {
    let dir = lines
        .iter()
        .find_map(|line| line.strip_prefix("loop\t"))
        .ok_or("loop-start named no loop for --asap")?;
    write_atomic(&Path::new(dir).join(URGENT), "")
}

/// Whether the run in `dir` is urgent.
fn is_urgent(dir: &Path) -> bool {
    let pairs = fs::read_to_string(dir.join(RUN_TSV)).unwrap_or_default();
    pairs
        .lines()
        .find_map(|line| line.strip_prefix("loop\t"))
        .is_some_and(|dir| Path::new(dir).join(URGENT).exists())
}

/// Whether `dir` is a step's directory of an urgent run.
pub fn is_step_of_one(dir: &Path) -> bool {
    dir.ancestors().nth(2).is_some_and(is_urgent)
}

/// What a brief says of it, but for a reviewer CLI, which runs no checks.
pub fn brief_part(run: &Run, is_panel: bool) -> &'static str {
    if !is_panel && is_urgent(&run.dir) {
        PART
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::{brief_part, is_step_of_one, note};
    use crate::implement_epic_commands::Run;
    use std::fs;

    #[test]
    fn a_loop_is_urgent_for_each_of_its_runs_once_it_was_noted() {
        let root = tempfile::tempdir().expect("a directory");
        let [first, own, other] = ["loop", "run", "other"].map(|name| root.path().join(name));
        for dir in [&first, &own.join("steps/s1"), &other.join("steps/s1")] {
            fs::create_dir_all(dir).expect("a directory");
        }
        let line = format!("loop\t{}", first.display());
        fs::write(own.join("run.tsv"), format!("epic\to/r#1\n{line}\n")).expect("a run");
        let run = Run { dir: own.clone() };
        assert!(!is_step_of_one(&own.join("steps/s1")));
        assert_eq!(brief_part(&run, false), "");
        note(&["protocol\t2".to_owned(), line]).expect("noted");
        assert!(is_step_of_one(&own.join("steps/s1")));
        assert!(!is_step_of_one(&other.join("steps/s1")));
        assert!(brief_part(&run, false).contains("urgent"));
        assert_eq!(brief_part(&run, true), "");
    }
}
