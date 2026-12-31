//! The programs of a run: which they are, and how they are stopped.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::host::{Host, Process};
use crate::queue::{lock, write_whole};

/// The file in a request's directory that names what the run started, one
/// `pid<TAB>start time` a line. Whoever comes after a dead run reads it.
const FILE: &str = "children";

/// Every process below `root` or in a process group of one of them.
pub fn family(root: u32, processes: &[Process]) -> Vec<Process> {
    let mut members = BTreeSet::from([root]);
    let mut groups = BTreeSet::from([root]);
    loop {
        let before = members.len();
        for process in processes {
            if members.contains(&process.parent) || groups.contains(&process.group) {
                members.insert(process.pid);
                // A child that made no group of its own is in a known one.
                if process.group == process.pid {
                    groups.insert(process.group);
                }
            }
        }
        if members.len() == before {
            break;
        }
    }
    processes
        .iter()
        .filter(|process| members.contains(&process.pid))
        .cloned()
        .collect()
}

/// The record at `path`. Only one that isn't there is empty.
fn recorded(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read.map_err(|error| format!("{}: {error}", path.display())),
    }
}

/// Add what runs now to the record. What was seen once stays in it, since a
/// process whose parent ended is no longer found below the run.
pub fn record(directory: &Path, running: &[Process]) -> Result<(), String> {
    let path = directory.join(FILE);
    let known = recorded(&path)?;
    let mut lines: BTreeSet<String> = known.lines().map(ToOwned::to_owned).collect();
    let before = lines.len();
    lines.extend(
        running
            .iter()
            .map(|process| format!("{}\t{}", process.pid, process.started)),
    );
    if lines.len() == before {
        return Ok(());
    }
    let text = lines.into_iter().collect::<Vec<_>>().join("\n");
    write_whole(&path, &text)
}

/// Whether `pid` runs below a program that the record in `directory` names.
pub fn is_below(directory: &Path, pid: u32, processes: &[Process]) -> bool {
    let known = fs::read_to_string(directory.join(FILE)).unwrap_or_default();
    let known: BTreeSet<&str> = known.lines().collect();
    let mut next = Some(pid);
    // A pid seen twice would be a circle.
    let mut passed = BTreeSet::new();
    while let Some(one) = next.and_then(|pid| processes.iter().find(|one| one.pid == pid)) {
        if known.contains(format!("{}\t{}", one.pid, one.started).as_str()) {
            return true;
        }
        next = passed.insert(one.pid).then_some(one.parent);
    }
    false
}

/// Processes that were seen, each by its pid and start time: another program
/// may have the pid by now.
pub type Seen = BTreeSet<(u32, String)>;

/// Those of `seen` that still run, with everything below them.
fn survivors(seen: &Seen, processes: &[Process]) -> BTreeSet<u32> {
    processes
        .iter()
        .filter(|process| seen.contains(&(process.pid, process.started.clone())))
        .flat_map(|process| family(process.pid, processes))
        .map(|process| process.pid)
        .collect()
}

/// Stop `root` and all below it or in its group, and look until they are gone.
/// The caller has not taken the end of `root` yet, so the pid is still its own.
pub fn stop_family(host: &dyn Host, root: u32) -> Result<(), String> {
    // A child in a group of its own is no longer found once its parent ended.
    let mut known = BTreeSet::new();
    for _ in 0..50 {
        let processes = host.processes()?;
        known.extend(
            family(root, &processes)
                .into_iter()
                .map(|process| (process.pid, process.started)),
        );
        let left: BTreeSet<u32> = processes
            .into_iter()
            .map(|process| (process.pid, process.started))
            .filter(|process| known.contains(process))
            .map(|(pid, _)| pid)
            .collect();
        if left.is_empty() {
            return Ok(());
        }
        host.signal("-KILL", &left);
        host.sleep(Duration::from_millis(100));
    }
    Err("they don't end".to_owned())
}

/// Stop all that were seen and all that is below `roots` or in their groups,
/// and look until they are gone. What is found on the way counts as seen, since
/// its parent can end before it does. Says whether they are gone.
///
/// A root is given with whether its end was taken. If so, its pid can be
/// another program's by now, unless its group still has members.
///
/// What is found also goes to the record in `directory` before it gets a
/// signal: whoever tries again after an error must find it without its parent.
pub fn stop_seen(
    host: &dyn Host,
    directory: &Path,
    roots: &[(u32, bool)],
    mut seen: Seen,
) -> Result<bool, String> {
    for attempt in 0..10 {
        let processes = host.processes()?;
        for (root, taken) in roots {
            if *taken && processes.iter().any(|process| process.pid == *root) {
                continue;
            }
            let family = family(*root, &processes);
            seen.extend(family.into_iter().map(|one| (one.pid, one.started)));
        }
        let left = survivors(&seen, &processes);
        if left.is_empty() {
            return Ok(true);
        }
        let found: Vec<Process> = processes
            .into_iter()
            .filter(|process| left.contains(&process.pid))
            .collect();
        // Without the record they are stopped all the same.
        let _ = record(directory, &found);
        let found = found.into_iter();
        seen.extend(found.map(|process| (process.pid, process.started)));
        host.signal(if attempt == 0 { "-TERM" } else { "-KILL" }, &left);
        host.sleep(Duration::from_millis(500));
    }
    Ok(false)
}

/// Stop everything that the run of `directory` started and left. Several who
/// wait can come to do this for the same dead run: they take turns, since each
/// adds to the record and the last removes it.
pub fn stop(host: &dyn Host, directory: &Path) -> Result<(), String> {
    let _turn = match lock(&directory.join("stopping")) {
        // Another has done it, and the ended request was removed since.
        Err(_) if matches!(directory.try_exists(), Ok(false)) => return Ok(()),
        turn => turn?,
    };
    let path = directory.join(FILE);
    let text = recorded(&path)?;
    let seen = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter_map(|(pid, started)| Some((pid.parse().ok()?, started.to_owned())))
        .collect();
    if !stop_seen(host, directory, &[], seen)? {
        return Err(format!(
            "programs of an ended run still run, see {}",
            path.display()
        ));
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home, process, starts};
    use crate::host::{Ended, Machine, Step};

    #[test]
    fn a_family_includes_children_in_their_own_groups() {
        let processes = [
            process(1, 0, 1, "launchd"),
            process(10, 1, 10, "cargo"),
            process(11, 10, 10, "test"),
            process(12, 11, 12, "daemon"),
            // Its parent ended; its group still tells whose it is.
            process(13, 1, 12, "orphan"),
            process(20, 1, 20, "other"),
        ];
        let pids: Vec<u32> = family(10, &processes).iter().map(|one| one.pid).collect();
        assert_eq!(pids, [10, 11, 12, 13]);
    }

    #[test]
    fn a_pid_that_another_program_has_now_is_left_alone() {
        let directory = tempfile::tempdir().expect("directory");
        let ours = process(10, 1, 10, "cargo");
        let mut reused = process(11, 1, 11, "editor");
        record(directory.path(), &[ours.clone(), reused.clone()]).expect("record");
        reused.started = "later".to_owned();
        let host = FakeHost::default();
        host.show(&[ours, reused]);
        stop(&host, directory.path()).expect("stopped");
        assert_eq!(host.signalled(), [10]);
    }

    /// The shell ends at the first signal, and what it had just started does
    /// not. The look between the two signals fails.
    #[test]
    fn a_program_found_while_stopping_is_found_again_after_an_error() {
        let directory = tempfile::tempdir().expect("directory");
        let shell = process(10, 1, 10, "sh");
        let host = FakeHost::default();
        host.show(&[shell.clone(), process(11, 10, 11, "late")]);
        host.stubborn.set(Some(11));
        record(directory.path(), std::slice::from_ref(&shell)).expect("record");
        let seen = [(10, shell.started)].into();
        let ended = stop_seen(&host, directory.path(), &[(10, false)], seen);
        assert_eq!(ended, Err("ps failed".to_owned()));
        assert_eq!(host.signalled(), [10]);
        stop(&host, directory.path()).expect("stopped");
        assert_eq!(host.signalled(), [10, 11]);
    }

    #[test]
    fn who_stops_a_dead_run_waits_for_another_who_does() {
        let home = Home::new(tempfile::tempdir().expect("directory"));
        let directory = home.path().to_owned();
        record(&directory, &[process(10, 1, 10, "sh")]).expect("record");
        let turn = lock(&directory.join("stopping")).expect("a turn");
        let (began, begins) = std::sync::mpsc::channel();
        let second = std::thread::spawn({
            let directory = directory.clone();
            move || {
                let host = FakeHost::default();
                host.show(&[process(11, 1, 11, "late")]);
                began.send(()).expect("told");
                stop(&host, &directory).expect("stopped");
                host.signalled()
            }
        });
        begins.recv().expect("it runs");
        // Time to read the record too early, if it did not wait.
        std::thread::sleep(Duration::from_millis(100));
        // The shell is gone, and the first finds what it left.
        record(&directory, &[process(11, 1, 11, "late")]).expect("record");
        drop(turn);
        assert_eq!(second.join().expect("an end"), [11]);
        assert!(!directory.join(FILE).exists());
        drop(home);
    }

    #[test]
    fn a_request_that_was_removed_meanwhile_has_nothing_left_to_stop() {
        let home = tempfile::tempdir().expect("directory");
        let gone = home.path().join("gone");
        assert_eq!(stop(&FakeHost::default(), &gone), Ok(()));
        fs::create_dir_all(gone.join("stopping")).expect("in the way");
        stop(&FakeHost::default(), &gone).expect_err("no lock");
        // Whether this one is there can't be seen.
        fs::write(home.path().join("file"), "").expect("a file");
        let hidden = home.path().join("file/request");
        stop(&FakeHost::default(), &hidden).expect_err("no lock");
    }

    /// One of the few tests with real programs: only they show that a program
    /// in a group of its own ends, and with it what it started.
    #[test]
    fn what_a_dead_run_left_is_stopped_with_all_it_started() {
        let _alone = starts();
        let request = tempfile::tempdir().expect("request");
        let host = Machine {
            own_groups: true,
            answer_within: Duration::from_secs(60),
        };
        let script = "sleep 60 & echo $! > nested; wait";
        let step = Step::new("left", request.path(), &["sh", "-c", script]);
        let nested = request.path().join("nested");
        let log = request.path().join("log");
        let mut program = host.start(&step, &log).expect("started");
        let root = program.pid();
        let processes = host.processes().expect("processes");
        record(request.path(), &family(root, &processes)).expect("record");
        let ready = (0..6_000).any(|_| {
            host.sleep(Duration::from_millis(10));
            fs::read_to_string(&nested).is_ok_and(|text| text.ends_with('\n'))
        });
        // The next worker knows no more than what is recorded by now.
        stop(&host, request.path()).expect("stopped");
        let ended = program.ended().expect("an end");
        assert!(ready, "the shell started nothing");
        assert!(matches!(ended, Some(Ended::Failed(None))), "{ended:?}");
        let nested = fs::read_to_string(&nested).expect("the nested program");
        let nested: u32 = nested.trim().parse().expect("a pid");
        let left = host.processes().expect("processes");
        assert!(left.iter().all(|one| one.pid != root && one.pid != nested));
        assert!(!request.path().join(FILE).exists());
    }

    #[test]
    fn a_record_that_is_no_text_is_refused_and_stays() {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join(FILE);
        fs::write(&path, b"10\t\xff\n").expect("record");
        let refused = record(directory.path(), &[process(11, 1, 11, "cargo")]);
        assert!(refused.expect_err("refused").contains(FILE));
        // Without it nobody would find what the dead run left.
        let refused = stop(&FakeHost::default(), directory.path());
        assert!(refused.expect_err("refused").contains(FILE));
        assert_eq!(fs::read(&path).expect("record"), b"10\t\xff\n");
    }
}
