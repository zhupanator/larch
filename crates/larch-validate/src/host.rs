//! What a validation needs of the machine: programs, processes and the clock.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::children;
use crate::credential_names::is_credential;

const PS: &str = "ps";
const KILL: &str = "kill";
pub const TOP: &str = "top";
/// How long one call of git, gh, `ps` or an installer may take. One that hangs
/// would hold the queue for every clone.
pub const CALL: Duration = Duration::from_secs(300);
/// How long a stopped call may take to be gone.
const GONE: Duration = Duration::from_secs(5);

/// One program to start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// The steps that must have passed before this one starts.
    pub needs: Vec<String>,
    pub kind: Kind,
    /// It asks GitHub, so it keeps `SIGN_IN`.
    pub signs_in: bool,
    /// How long a call may take, where it is less than for others.
    pub within: Option<Duration>,
}

/// What a step is besides a program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Program,
    /// It prints test programs, which then run in its place, see `suite.rs`.
    /// It has passed once they have. What it prints goes to `Running::told`
    /// alone, in no file.
    Lists,
    /// A test program, which takes this many of the places for test programs. Its
    /// output says how many tests it has, how each ended, and that it left out
    /// `left_out`. That is none for doctests, which report for each crate.
    Tests {
        places: u32,
        left_out: Option<usize>,
    },
}

impl Kind {
    /// How many places it takes among the test programs.
    pub const fn places(&self) -> u32 {
        match self {
            Self::Tests { places, .. } => *places,
            Self::Program | Self::Lists => 0,
        }
    }
}

impl Step {
    pub fn new(name: &str, cwd: &Path, argv: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            argv: argv.iter().map(|word| (*word).to_owned()).collect(),
            env: Vec::new(),
            cwd: cwd.to_owned(),
            needs: Vec::new(),
            kind: Kind::Program,
            signs_in: false,
            within: None,
        }
    }

    pub const fn of_kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    pub fn after(mut self, needs: &[&str]) -> Self {
        self.needs = needs.iter().map(|name| (*name).to_owned()).collect();
        self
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
    /// With its exit code, which a program that a signal ended has not.
    Failed(Option<i32>),
}

/// A program that `Host::start` started.
pub trait Running {
    fn pid(&self) -> u32;
    /// How it ended, or none while it runs. Until this gives an end, no other
    /// program gets its pid.
    fn ended(&mut self) -> Result<Option<Ended>, String>;
    /// What a program of `Host::pipe` printed. To be asked once it has ended and
    /// nothing that it started is left, since that could hold the pipe.
    fn told(&mut self) -> Result<String, String> {
        Err("its output is in a file".to_owned())
    }
}

pub trait Host {
    /// Run a short program to its end: its exit code, which a program that a
    /// signal ended has not, and its output. One that doesn't end in time is
    /// stopped with what it started, and that is an error.
    fn capture(&self, step: &Step) -> Result<(Option<i32>, String), String>;
    /// Start a program with its output in `log`.
    fn start(&self, step: &Step, log: &Path) -> Result<Box<dyn Running>, String>;
    /// Start a program whose output stays in memory. Its errors are dropped.
    fn pipe(&self, step: &Step) -> Result<Box<dyn Running>, String>;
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

/// The settings of the caller that a command of theirs keeps, though a check doesn't.
/// Those of `make` are for the programs that it starts itself.
pub fn kept() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| foreign(name) && !withheld(name, false))
        .filter(|(name, _)| {
            !["MAKE", "MFLAGS", "LARCH_TURN"]
                .iter()
                .any(|make| name.starts_with(make))
        })
        .collect()
}

/// The credentials that validation needs, each of them for `gh`, and for `git`
/// where `gh` is its credential helper: they read pull requests, fetch, and push
/// a receipt. `gh auth login` needs neither variable, but GitHub's own runners
/// sign in by one.
const SIGN_IN: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

/// Keep the caller's credentials from a program, but for `SIGN_IN` if it signs
/// in. A check runs the code of a branch, and what it prints gets into a log.
pub fn withhold_credentials(command: &mut Command, signs_in: bool) {
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|name| withheld(name, signs_in)) {
            command.env_remove(name);
        }
    }
}

fn withheld(name: &str, signs_in: bool) -> bool {
    is_credential(name) && !(signs_in && SIGN_IN.contains(&name))
}

fn command(step: &Step) -> Result<Command, String> {
    let (program, arguments) = step.argv.split_first().ok_or("a step without a program")?;
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok the one runner of a crate without dependencies
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(foreign) {
            command.env_remove(name);
        }
    }
    withhold_credentials(&mut command, step.signs_in);
    command
        // The Makefile lets nothing below this ask for a turn.
        .env("LARCH_TURN", "held")
        .args(arguments)
        .current_dir(&step.cwd)
        .envs(step.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    Ok(command)
}

type Reader = JoinHandle<io::Result<Vec<u8>>>;

fn read(pipe: Option<impl Read + Send + 'static>) -> Reader {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    })
}

/// Start a call with readers of its output. Its group tells what it started,
/// even once the call has ended.
fn call(step: &Step) -> Result<(Child, [Reader; 2]), String> {
    let mut child = command(step)?
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| cannot_start(step, &error))?;
    let readers = [read(child.stdout.take()), read(child.stderr.take())];
    Ok((child, readers))
}

impl Running for Child {
    fn pid(&self) -> u32 {
        self.id()
    }

    fn ended(&mut self) -> Result<Option<Ended>, String> {
        let status = self.try_wait().map_err(|error| error.to_string())?;
        Ok(status.map(|status| {
            if status.success() {
                Ended::Passed
            } else {
                Ended::Failed(status.code())
            }
        }))
    }
}

struct Piped {
    child: Child,
    reader: Option<Reader>,
}

impl Running for Piped {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn ended(&mut self) -> Result<Option<Ended>, String> {
        self.child.ended()
    }

    fn told(&mut self) -> Result<String, String> {
        // A program that nobody saw could still hold the pipe.
        let began = Instant::now();
        while self.reader.as_ref().is_some_and(|one| !one.is_finished()) {
            if began.elapsed() >= GONE {
                return Err("a program still holds its output".to_owned());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let reader = self.reader.take().ok_or("its output was read before")?;
        let bytes = reader.join().map_err(|_| "its output was not read")?;
        let bytes = bytes.map_err(|error| error.to_string())?;
        // Changed bytes would change what the list says, and nobody is told them.
        String::from_utf8(bytes).map_err(|_| "its output is no text".to_owned())
    }
}

impl Machine {
    /// Wait until nobody holds the output of a call and the call has ended. In
    /// that order: until its end is taken, no other program gets its pid.
    fn end_of(
        &self,
        child: &mut Child,
        readers: &[Reader; 2],
        within: Duration,
    ) -> Result<Option<ExitStatus>, String> {
        let began = Instant::now();
        loop {
            if readers.iter().all(JoinHandle::is_finished)
                && let Some(status) = child.try_wait().map_err(|error| error.to_string())?
            {
                return Ok(Some(status));
            }
            if began.elapsed() >= within {
                return Ok(None);
            }
            self.sleep(Duration::from_millis(2));
        }
    }

    /// Stop a call with all it started, and make sure that they are gone.
    /// `look` sees and stops them. Whatever fails, the call is waited for.
    fn stop(
        &self,
        look: &dyn Host,
        step: &Step,
        child: &mut Child,
        readers: &[Reader; 2],
    ) -> Result<(), String> {
        let mut wrong = Vec::new();
        if [PS, KILL, TOP].contains(&step.name.as_str()) {
            // They start nothing, and stopping others needs the first two.
            wrong.extend(child.kill().err().map(|error| error.to_string()));
        } else if let Err(why) = children::stop_family(look, child.id()) {
            wrong.push(why);
            wrong.extend(self.stop_group(child).err());
        }
        if self.end_of(child, readers, GONE)?.is_none() {
            wrong.push("a program still holds its output".to_owned());
        }
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("; "))
        }
    }

    /// Stop the group of a call. Without a look at the processes it is all that
    /// is known.
    fn stop_group(&self, child: &mut Child) -> Result<(), String> {
        let group = format!("-{}", child.id());
        let step = Step::new(KILL, Path::new("/"), &[KILL, "-KILL", "--", &group]);
        let why = match self.capture(&step) {
            Ok((Some(0), _)) => return Ok(()),
            Ok((_, text)) => text,
            Err(error) => error,
        };
        // The call itself can be stopped without another program.
        let _ = child.kill();
        Err(format!("its group was not stopped: {}", why.trim()))
    }
}

impl Host for Machine {
    fn capture(&self, step: &Step) -> Result<(Option<i32>, String), String> {
        let (mut child, readers) = call(step)?;
        let within = step.within.unwrap_or(self.answer_within);
        let Some(status) = self.end_of(&mut child, &readers, within)? else {
            let call: Vec<&str> = step.argv.iter().take(2).map(String::as_str).collect();
            let late = format!(
                "`{}` did not end within {} s",
                call.join(" "),
                within.as_secs()
            );
            let host = Self {
                own_groups: self.own_groups,
                answer_within: CALL,
            };
            return Err(match host.stop(&host, step, &mut child, &readers) {
                Ok(()) => format!("{late} and was stopped"),
                Err(why) => format!("{late}, and what it started may still run: {why}"),
            });
        };
        let [output, errors] = readers.map(|reader| {
            let bytes = reader
                .join()
                .map_err(|_| "its output was not read".to_owned());
            bytes
                .and_then(|bytes| bytes.map_err(|error| error.to_string()))
                .map_err(|why| format!("{}: {why}", step.name))
        });
        let mut text = String::from_utf8_lossy(&output?).into_owned();
        let errors = errors?;
        if !status.success() {
            text.push_str(&String::from_utf8_lossy(&errors));
        }
        Ok((status.code(), text))
    }

    fn start(&self, step: &Step, log: &Path) -> Result<Box<dyn Running>, String> {
        let file = File::create(log).map_err(|error| format!("{}: {error}", log.display()))?;
        let errors = file.try_clone().map_err(|error| error.to_string())?;
        let mut command = command(step)?;
        if self.own_groups {
            command.process_group(0);
        }
        let child = command
            .stdout(file)
            .stderr(errors)
            .spawn()
            .map_err(|error| cannot_start(step, &error))?;
        Ok(Box::new(child))
    }

    fn pipe(&self, step: &Step) -> Result<Box<dyn Running>, String> {
        let mut command = command(step)?;
        if self.own_groups {
            command.process_group(0);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| cannot_start(step, &error))?;
        let reader = Some(read(child.stdout.take()));
        Ok(Box::new(Piped { child, reader }))
    }

    fn processes(&self) -> Result<Vec<Process>, String> {
        let columns = "pid=,ppid=,pgid=,rss=,stat=,lstart=,comm=";
        let mut step = Step::new(PS, Path::new("/"), &[PS, "-axo", columns]);
        step.env.push(("LC_ALL".to_owned(), "C".to_owned()));
        let (code, text) = self.capture(&step)?;
        if code != Some(0) {
            return Err(format!("ps failed: {}", text.trim()));
        }
        Ok(text.lines().filter_map(parse_process).collect())
    }

    fn signal(&self, name: &str, pids: &BTreeSet<u32>) {
        let mut step = Step::new(KILL, Path::new("/"), &[KILL, name]);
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
    use crate::fake::{FakeHost, starts};
    use std::fs;

    /// It needs real programs: only they show that nothing is left running.
    #[test]
    fn a_call_that_does_not_end_is_stopped_with_what_it_started() {
        let _alone = starts();
        // The second ends at once, and only what it started holds its output.
        for script in [
            "sleep 600 & echo $! > nested; wait",
            "sleep 600 & echo $! > nested",
        ] {
            let home = tempfile::tempdir().expect("home");
            let step = Step::new("git", home.path(), &["sh", "-c", script]);
            let mut host = Machine {
                own_groups: true,
                answer_within: Duration::from_millis(100),
            };
            // On a loaded machine the program may have started nothing by then.
            let nested: u32 = loop {
                let why = host.capture(&step).expect_err("it never ends");
                assert!(why.contains("`sh -c` did not end within"), "{why}");
                assert!(why.ends_with("and was stopped"), "{why}");
                let text = fs::read_to_string(home.path().join("nested")).unwrap_or_default();
                if text.ends_with('\n') {
                    break text.trim().parse().expect("a pid");
                }
                host.answer_within *= 2;
            };
            host.answer_within = CALL;
            let processes = host.processes().expect("processes");
            assert!(
                processes.iter().all(|process| process.pid != nested),
                "it still runs after `{script}`"
            );
        }
    }

    #[test]
    fn a_pipe_gives_whole_text_and_waits_for_no_program_that_holds_it() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let told = |script: &str| {
            let step = Step::new("list", home.path(), &["sh", "-c", script]);
            let mut program = host.pipe(&step).expect("a start");
            while program.ended().expect("an end").is_none() {
                host.sleep(Duration::from_millis(2));
            }
            let told = program.told();
            // Its end was taken, so only its group is still its own.
            let taken = [(program.pid(), true)];
            let gone = children::stop_seen(&host, home.path(), &taken, children::Seen::new());
            assert_eq!(gone, Ok(true), "nothing is left");
            told
        };
        let kept = told("echo out; echo secret >&2");
        assert_eq!(kept, Ok("out\n".to_owned()));
        let why = told("printf '\\377'").expect_err("no text");
        assert_eq!(why, "its output is no text");
        let why = told("echo out; sleep 600 &").expect_err("it is held");
        assert_eq!(why, "a program still holds its output");
    }

    #[test]
    fn a_call_is_waited_for_when_the_look_at_the_processes_fails() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let script = "sleep 600 & echo $! > nested";
        let step = Step::new("git", home.path(), &["sh", "-c", script]);
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let (mut child, readers) = call(&step).expect("started");
        let nested: u32 = loop {
            let text = fs::read_to_string(home.path().join("nested")).unwrap_or_default();
            if text.ends_with('\n') {
                break text.trim().parse().expect("a pid");
            }
            host.sleep(Duration::from_millis(2));
        };
        let blind = FakeHost::default();
        blind.blind.set(true);
        let why = host
            .stop(&blind, &step, &mut child, &readers)
            .expect_err("others may still run");
        assert_eq!(why, "ps failed");
        assert!(readers.iter().all(JoinHandle::is_finished));
        let processes = host.processes().expect("processes");
        assert!(processes.iter().all(|process| process.pid != nested));
    }

    #[test]
    fn a_call_tells_its_exit_code_from_an_end_by_a_signal() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        for (script, code) in [
            ("exit 0", Some(0)),
            ("exit 3", Some(3)),
            ("kill -9 $$", None),
        ] {
            let step = Step::new("git", Path::new("/"), &["sh", "-c", script]);
            assert_eq!(host.capture(&step), Ok((code, String::new())), "{script}");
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

    /// Says which of the made-up variables each kind of step gets, never a value.
    /// The next test starts it, in a process of its own.
    #[test]
    #[ignore = "the next test starts it"]
    fn what_a_step_gets() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let shows = "echo ${ODD_TOKEN+odd} ${GH_TOKEN+gh} ${GITHUB_TOKEN+github} ${PLAIN+plain}";
        let mut step = Step::new("shows", Path::new("/"), &["sh", "-c", shows]);
        let home = tempfile::tempdir().expect("home");
        let log = home.path().join("log");
        let mut check = host.start(&step, &log).expect("a start");
        while check.ended().expect("an end").is_none() {
            host.sleep(Duration::from_millis(2));
        }
        println!("check: {}", fs::read_to_string(log).expect("log"));
        let mut list = host.pipe(&step).expect("a start");
        while list.ended().expect("an end").is_none() {
            host.sleep(Duration::from_millis(2));
        }
        println!("list: {}", list.told().expect("text"));
        step.signs_in = true;
        let (_, signs_in) = host.capture(&step).expect("an answer");
        println!("signs in: {signs_in}");
    }

    /// A program with made-up credentials and none of the caller's.
    fn given(program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program); // lint-subprocess-via-runner: ok the test needs made-up credentials in the environment of a caller
        command.env_clear();
        for name in ["PATH", "HOME", "TMPDIR", "LLVM_PROFILE_FILE"] {
            command.envs(std::env::var_os(name).map(|value| (name, value)));
        }
        for name in ["ODD_TOKEN", "GH_TOKEN", "GITHUB_TOKEN", "PLAIN"] {
            command.env(name, "made-up");
        }
        command
    }

    #[test]
    fn a_check_gets_no_credential_and_what_signs_in_only_its_own() {
        let _alone = starts();
        let output = given(std::env::current_exe().expect("this program"))
            .args(["--exact", "host::tests::what_a_step_gets", "--ignored"])
            .args(["--nocapture", "--test-threads", "1"])
            .output()
            .expect("a run");
        let text = String::from_utf8(output.stdout).expect("text");
        assert!(output.status.success(), "{text}");
        assert!(text.contains("check: plain\n"), "{text}");
        assert!(text.contains("list: plain\n"), "{text}");
        assert!(text.contains("signs in: gh github plain\n"), "{text}");
    }

    #[test]
    fn make_gives_no_recipe_a_credential() {
        let _alone = starts();
        let home = tempfile::tempdir().expect("home");
        let file = home.path().join("Makefile");
        // `-C` comes first, so this includes the repository's own.
        let shows =
            "echo $${ODD_TOKEN+odd} $${GH_TOKEN+gh} $${GITHUB_TOKEN+github} $${PLAIN+plain}";
        let text = format!("include Makefile\nVALIDATE_RUN = {shows}; true\nshows:\n\t@{shows}\n");
        fs::write(&file, text).expect("makefile");
        let make = |arguments: &[&str]| {
            given("make")
                .args(["--no-print-directory", "-C"])
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .args(["-o", "target/validate/larch-validate", "-f"])
                .arg(&file)
                .args(arguments)
                .output()
                .expect("a run")
        };
        let output = make(&["shows", "validate"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "plain\nplain\n");
        for (setting, why) in [
            // Make hands its command line on in MAKEFLAGS.
            ("ODD_TOKEN=made-up", "give ODD_TOKEN to every recipe"),
            // Nobody can empty the list.
            ("CREDENTIAL_NAMES=", ""),
            ("CREDENTIALS=", ""),
        ] {
            let output = make(&["shows", setting]);
            let told = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.success(), why.is_empty(), "{setting}: {told}");
            assert!(told.contains(why) && !told.contains("made-up"), "{told}");
            let seen = String::from_utf8_lossy(&output.stdout);
            assert!(["", "plain\n"].contains(&&*seen), "{setting}: {seen}");
        }
    }
}
