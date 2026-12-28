//! The programs of a run: which they are, and how they are stopped.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::host::{Host, Process};
use crate::queue::write_whole;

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

/// Add what runs now to the record. What was seen once stays in it, since a
/// process whose parent ended is no longer found below the run.
pub fn record(directory: &Path, running: &[Process]) -> Result<(), String> {
    let path = directory.join(FILE);
    let known = fs::read_to_string(&path).unwrap_or_default();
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

/// The recorded processes that still run, with everything below them. A pid
/// counts only with its start time, since another program may have it by now.
fn survivors(directory: &Path, processes: &[Process]) -> BTreeSet<u32> {
    let text = fs::read_to_string(directory.join(FILE)).unwrap_or_default();
    let recorded: BTreeSet<(&str, &str)> = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    processes
        .iter()
        .filter(|process| {
            recorded.contains(&(process.pid.to_string().as_str(), process.started.as_str()))
        })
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

/// Stop everything that the run of `directory` started and left.
pub fn stop(host: &dyn Host, directory: &Path) -> Result<(), String> {
    for attempt in 0..10 {
        let left = survivors(directory, &host.processes()?);
        if left.is_empty() {
            return match fs::remove_file(directory.join(FILE)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(error.to_string())
                }
                _ => Ok(()),
            };
        }
        host.signal(if attempt == 0 { "-TERM" } else { "-KILL" }, &left);
        host.sleep(Duration::from_millis(500));
    }
    Err(format!(
        "programs of an ended run still run, see {}",
        directory.join(FILE).display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, process, starts};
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
        let mut root = 0;
        let ended = host.run(&step, &request.path().join("log"), &mut |pid, processes| {
            root = pid;
            record(request.path(), &family(pid, processes)).expect("record");
            while !fs::read_to_string(&nested).is_ok_and(|text| text.ends_with('\n')) {
                host.sleep(Duration::from_millis(10));
            }
            // The next worker knows no more than what is recorded by now.
            stop(&host, request.path()).expect("stopped");
            false
        });
        assert_eq!(ended, Ok(Ended::Stopped));
        let nested = fs::read_to_string(&nested).expect("the nested program");
        let nested: u32 = nested.trim().parse().expect("a pid");
        let left = host.processes().expect("processes");
        assert!(left.iter().all(|one| one.pid != root && one.pid != nested));
        assert!(!request.path().join(FILE).exists());
    }
}
