//! What a validation needs of the machine: programs, processes and the clock.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::children;

const LOOK_AT_PROCESSES: Duration = Duration::from_secs(5);
const PS: &str = "ps";
/// How long one call of git, gh, `ps` or an installer may take. One that hangs
/// would hold the queue for every clone.
pub const CALL: Duration = Duration::from_secs(300);

/// One program to start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

impl Step {
    pub fn new(name: &str, cwd: &Path, argv: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            argv: argv.iter().map(|word| (*word).to_owned()).collect(),
            env: Vec::new(),
            cwd: cwd.to_owned(),
        }
    }

    pub fn with_env(mut self, env: &[(String, String)]) -> Self {
        self.env.extend_from_slice(env);
        self
    }
}

/// One row of `ps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    pub group: u32,
    pub rss_kib: u64,
    /// The start time as `ps` prints it. With the pid it names one process.
    pub started: String,
    pub program: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Passed,
    Failed,
    /// `watch` asked for the end.
    Stopped,
}

pub trait Host {
    /// Run a short program to its end: whether it passed, and its output. One
    /// that doesn't end in time is stopped, and that is an error.
    fn capture(&self, step: &Step) -> Result<(bool, String), String>;
    /// Run a program with its output in `log`. `watch` sees the processes every
    /// few seconds, and ends the program by returning false.
    fn run(
        &self,
        step: &Step,
        log: &Path,
        watch: &mut dyn FnMut(u32, &[Process]) -> bool,
    ) -> Result<Ended, String>;
    fn processes(&self) -> Result<Vec<Process>, String>;
    fn signal(&self, name: &str, pids: &BTreeSet<u32>);
    fn now(&self) -> u64;
    fn sleep(&self, time: Duration);
}

pub struct Machine {
    /// Give each check a process group of its own, for a run that nobody
    /// watches. Without it, what stops the caller's group stops the check too.
    pub own_groups: bool,
    /// How long a call of `capture` may take.
    pub answer_within: Duration,
}

/// Settings of the caller that would change what is built or checked.
fn foreign(name: &str) -> bool {
    [
        "LARCH_",
        "CARGO_",
        "RUST",
        "GIT_",
        "LLVM_",
        "MAKE",
        "MFLAGS",
        // The Makefile takes these from the environment.
        "VALIDATE_",
        "HARNESS_",
        // Pre-commit passes the hooks that SKIP names without running them.
        "SKIP",
        "PRE_COMMIT",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        && !matches!(name, "CARGO_HOME" | "RUSTUP_HOME" | "LARCH_VALIDATE_TOOLS")
}

fn command(step: &Step) -> Result<Command, String> {
    let (program, arguments) = step.argv.split_first().ok_or("a step without a program")?;
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok the one runner of a crate without dependencies
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(foreign) {
            command.env_remove(name);
        }
    }
    command
        .args(arguments)
        .current_dir(&step.cwd)
        .envs(step.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    Ok(command)
}

impl Host for Machine {
    fn capture(&self, step: &Step) -> Result<(bool, String), String> {
        let child = command(step)?
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| cannot_start(step, &error))?;
        let root = child.id();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            // Nobody listens any more once the time is up.
            let _ = sender.send(child.wait_with_output());
        });
        let Ok(output) = receiver.recv_timeout(self.answer_within) else {
            let mut pids = BTreeSet::from([root]);
            // The look at the processes is such a call itself.
            if step.name != PS
                && let Ok(processes) = self.processes()
            {
                let running = children::family(root, &processes);
                pids.extend(running.iter().map(|process| process.pid));
            }
            self.signal("-KILL", &pids);
            let call: Vec<&str> = step.argv.iter().take(2).map(String::as_str).collect();
            return Err(format!(
                "`{}` did not end within {} s and was stopped",
                call.join(" "),
                self.answer_within.as_secs()
            ));
        };
        let output = output.map_err(|error| format!("{}: {error}", step.name))?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.status.success() {
            text.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        Ok((output.status.success(), text))
    }

    fn run(
        &self,
        step: &Step,
        log: &Path,
        watch: &mut dyn FnMut(u32, &[Process]) -> bool,
    ) -> Result<Ended, String> {
        let file = File::create(log).map_err(|error| format!("{}: {error}", log.display()))?;
        let errors = file.try_clone().map_err(|error| error.to_string())?;
        let mut command = command(step)?;
        if self.own_groups {
            command.process_group(0);
        }
        let mut child = command
            .stdout(file)
            .stderr(errors)
            .spawn()
            .map_err(|error| cannot_start(step, &error))?;
        let mut looked: Option<Instant> = None;
        loop {
            if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                return Ok(if status.success() {
                    Ended::Passed
                } else {
                    Ended::Failed
                });
            }
            if looked.is_none_or(|at| at.elapsed() >= LOOK_AT_PROCESSES) {
                looked = Some(Instant::now());
                if !watch(child.id(), &self.processes()?) {
                    child.wait().map_err(|error| error.to_string())?;
                    return Ok(Ended::Stopped);
                }
            }
            self.sleep(Duration::from_millis(100));
        }
    }

    fn processes(&self) -> Result<Vec<Process>, String> {
        let columns = "pid=,ppid=,pgid=,rss=,stat=,lstart=,comm=";
        let mut step = Step::new(PS, Path::new("/"), &[PS, "-axo", columns]);
        step.env.push(("LC_ALL".to_owned(), "C".to_owned()));
        let (passed, text) = self.capture(&step)?;
        if !passed {
            return Err(format!("ps failed: {}", text.trim()));
        }
        Ok(text.lines().filter_map(parse_process).collect())
    }

    fn signal(&self, name: &str, pids: &BTreeSet<u32>) {
        let mut step = Step::new("kill", Path::new("/"), &["kill", name]);
        step.argv.extend(pids.iter().map(ToString::to_string));
        // A process that has just ended makes `kill` fail. The caller looks again.
        let _ = self.capture(&step);
    }

    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs())
    }

    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

fn cannot_start(step: &Step, error: &io::Error) -> String {
    let program = step.argv.first().map_or("", String::as_str);
    format!("{}: can't start {program}: {error}", step.name)
}

/// A row of `ps`, but none for a program that has ended and only waits for its
/// parent to notice: nothing can stop it any further.
pub fn parse_process(line: &str) -> Option<Process> {
    let mut words = line.split_whitespace();
    let pid = words.next()?.parse().ok()?;
    let parent = words.next()?.parse().ok()?;
    let group = words.next()?.parse().ok()?;
    let rss_kib = words.next()?.parse().ok()?;
    if words.next()?.starts_with('Z') {
        return None;
    }
    let started = words.by_ref().take(5).collect::<Vec<_>>().join(" ");
    let program = words.collect::<Vec<_>>().join(" ");
    (!program.is_empty()).then_some(Process {
        pid,
        parent,
        group,
        rss_kib,
        started,
        program,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use std::fs;

    /// It needs real programs: only they show that nothing is left running.
    #[test]
    fn a_call_that_does_not_end_is_stopped_with_what_it_started() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let nested = home.path().join("nested");
        let script = "sleep 600 & echo $! > nested; wait";
        let step = Step::new("git", home.path(), &["sh", "-c", script]);
        let mut host = Machine {
            own_groups: true,
            answer_within: Duration::from_millis(100),
        };
        // On a loaded machine the program may have started nothing by then.
        let nested: u32 = loop {
            let why = host.capture(&step).expect_err("it never ends");
            assert!(why.contains("`sh -c` did not end within"), "{why}");
            let text = fs::read_to_string(&nested).unwrap_or_default();
            if text.ends_with('\n') {
                break text.trim().parse().expect("a pid");
            }
            host.answer_within *= 2;
        };
        host.answer_within = Duration::from_secs(60);
        let began = Instant::now();
        loop {
            let processes = host.processes().expect("processes");
            if processes.iter().all(|process| process.pid != nested) {
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(60), "it still runs");
            host.sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_row_of_ps_keeps_spaces_in_the_program() {
        let row =
            "  12     1    12  17024 Ss   Mon Dec 28 07:01:02 2026 /Applications/A B/fseventsd";
        let process = parse_process(row).expect("a process");
        assert_eq!(process.started, "Mon Dec 28 07:01:02 2026");
        assert_eq!(process.program, "/Applications/A B/fseventsd");
        assert_eq!((process.pid, process.rss_kib), (12, 17_024));
        assert_eq!(parse_process("PID PPID"), None);
        assert_eq!(parse_process(&row.replace("Ss", "Z ")), None);
    }

    #[test]
    fn settings_of_the_caller_do_not_reach_a_check() {
        for name in [
            "CARGO_TARGET_DIR",
            "RUSTFLAGS",
            "LARCH_BINARY",
            "GIT_DIR",
            "MAKEFLAGS",
            "SKIP",
            "PRE_COMMIT_HOME",
            "VALIDATE_CHANGED",
            "HARNESS_LARCH",
        ] {
            assert!(foreign(name), "{name}");
        }
        for name in ["PATH", "HOME", "CARGO_HOME", "LARCH_VALIDATE_TOOLS"] {
            assert!(!foreign(name), "{name}");
        }
    }
}
