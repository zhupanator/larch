//! `/implement-epic --asap` (#10413): every check of the run is urgent in the
//! queue of a repository that has one.

use super::{
    Run,
    ledger::{RUN_TSV, read_pairs},
    looping::read,
    write_atomic,
};
use std::path::Path;

/// The file of the loop directory that holds the id of the urgent loop. A later
/// loop of the epic takes the same directory with another id.
const URGENT: &str = "asap";
/// The flag as a command that goes on ends with it.
pub const FLAG: &str = " --asap";
const PART: &str = "
**Urgent checks.** The operator started this run with `--asap`. `checks run` marks its checks as urgent by itself. Run each other check that waits in a queue of the repository in its class for urgent work, as the repository's rules name it. Mark nothing else.
";

/// Note it for the loop that `loop-start` answered with `lines`. A start that
/// sends the driver to another installation started none: that one's notes it.
///
/// # Errors
/// Names the file that can't be written.
pub fn note(lines: &[String]) -> Result<(), String> {
    // An epic that is closed already has no loop to mark.
    let over = lines.first().is_some_and(|line| line == "done");
    if over || lines.iter().any(|line| line.starts_with("installation\t")) {
        return Ok(());
    }
    let dir = lines
        .iter()
        .find_map(|line| line.strip_prefix("loop\t"))
        .ok_or("loop-start named no loop for --asap")?;
    let dir = Path::new(dir);
    write_atomic(&dir.join(URGENT), &read(dir, "loop"))
}

/// `lines` that end the loop in `dir`: the resume line of an urgent loop asks
/// for the same.
pub fn resumed(dir: &Path, mut lines: Vec<String>) -> Vec<String> {
    for line in &mut lines {
        if line.starts_with("resume\t") {
            line.push_str(suffix(dir));
        }
    }
    lines
}

/// What a command to go on with the loop in `dir` ends with.
pub fn suffix(dir: &Path) -> &'static str {
    if is_loop_urgent(dir, &read(dir, "loop")) {
        FLAG
    } else {
        ""
    }
}

fn is_loop_urgent(dir: &Path, id: &str) -> bool {
    !id.trim().is_empty() && read(dir, URGENT).trim() == id.trim()
}

/// Whether the run in `dir` is urgent; `None` where there is no run.
fn urgency(dir: &Path) -> Option<bool> {
    let pairs = read_pairs(&dir.join(RUN_TSV));
    if pairs.is_empty() {
        return None;
    }
    let (place, id) = (pairs.get("loop"), pairs.get("loop_id"));
    Some(
        place
            .zip(id)
            .is_some_and(|(place, id)| is_loop_urgent(Path::new(place), id)),
    )
}

/// Whether the run whose step's directory `dir` is, is urgent; `None` for a
/// directory of anything else.
pub fn step_urgency(dir: &Path) -> Option<bool> {
    dir.ancestors().nth(2).and_then(urgency)
}

/// What a brief says of it, but for a reviewer CLI, which runs no checks.
pub fn brief_part(run: &Run, is_panel: bool) -> &'static str {
    if !is_panel && urgency(&run.dir) == Some(true) {
        PART
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::{brief_part, note, resumed, step_urgency};
    use crate::implement_epic_commands::Run;
    use std::fs;

    #[test]
    fn a_loop_is_urgent_for_its_own_runs_and_not_for_those_of_the_next() {
        let root = tempfile::tempdir().expect("a directory");
        let place = root.path().join("loop");
        fs::create_dir_all(&place).expect("a directory");
        fs::write(place.join("loop"), "first\n").expect("the loop's id");
        let [own, next] = ["first", "second"].map(|id| {
            let dir = root.path().join(id);
            fs::create_dir_all(dir.join("steps/s1")).expect("a directory");
            let place = place.display();
            fs::write(
                dir.join("run.tsv"),
                format!("loop\t{place}\nloop_id\t{id}\n"),
            )
            .expect("a run");
            Run { dir }
        });
        let of = |run: &Run| step_urgency(&run.dir.join("steps/s1"));
        let resume = || {
            resumed(
                &place,
                vec![
                    "stop\twhy".to_owned(),
                    "resume\t/implement-epic e".to_owned(),
                ],
            )
        };
        assert_eq!((of(&own), brief_part(&own, false)), (Some(false), ""));
        assert_eq!(resume()[1], "resume\t/implement-epic e");
        note(&["installation\t/root\t/file".to_owned()]).expect("another one's");
        assert_eq!(of(&own), Some(false));
        note(&[format!("loop\t{}", place.display())]).expect("noted");
        assert_eq!((of(&own), of(&next)), (Some(true), Some(false)));
        assert_eq!(resume(), ["stop\twhy", "resume\t/implement-epic e --asap"]);
        assert!(brief_part(&own, false).contains("urgent"));
        assert_eq!((brief_part(&own, true), brief_part(&next, false)), ("", ""));
        // The next loop takes the directory over, without the flag.
        fs::write(place.join("loop"), "second\n").expect("the loop's id");
        assert_eq!(
            (of(&next), resume()[1].as_str()),
            (Some(false), "resume\t/implement-epic e")
        );
        assert_eq!(step_urgency(root.path()), None);
    }
}
