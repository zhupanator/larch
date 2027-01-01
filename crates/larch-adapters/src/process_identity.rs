//! Concrete process-identity host using nix signals and allowlisted `ps`/`pgrep`.

use crate::{
    process::{NoopProcessObserver, TokioProcessRunner},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ExternalProgram, HostUtilityProgram,
    IdentityProbeOutput, PROCESS_IDENTITY_PS_TIMEOUT, ProcessBirthIdentity,
    ProcessBirthIdentityProbeOutput, ProcessErrorKind, ProcessIdentityHost, ProcessOutput,
    ProcessRequest, ProcessRequestError, ProcessRow, TerminateSignal,
};

const SYSTEM_HOST_UTILITY_PATH: &str = "/usr/bin:/bin";
#[cfg(target_os = "macos")]
use nix::{errno::Errno, unistd::getsid};
use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, getpgid, getppid},
};
use std::{
    cell::Cell,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process,
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How much one utility may print.
const ANSWER_LIMIT: NonZeroUsize = NonZeroUsize::new(1024 * 1024).unwrap();
/// How much `ps` may print of every process with its arguments.
///
/// One process alone may have 1 MiB of them. On a Mac with several builds the
/// list passed half of that, and a list that is cut counts as none. The buffer
/// grows on demand.
const PROCESS_LIST_LIMIT: NonZeroUsize = NonZeroUsize::new(64 * 1024 * 1024).unwrap();

#[cfg(unix)]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(target_os = "macos")]
use libproc::{
    bsd_info::BSDInfo,
    kinfo::KinfoProc,
    proc_pid::{kproc_info_raw, pidinfo},
    processes::{ProcFilter, pids_by_type},
};

/// The launch of one process utility, `ps` or `pgrep`. Every one is made here.
///
/// It runs in a directory that no caller can remove: a daemon outlives the
/// worktree it was started in, and has to stop its worker all the same. `ps`
/// prints a start time in one fixed zone, since the text is kept and compared
/// later, when the system may be in another one. It is found only through the
/// platform's system directories: session setup and parity isolation both scrub
/// `PATH`, and a partial one must not weaken the protection from reused PIDs.
///
/// # Errors
/// A time limit of zero.
pub fn process_utility_request<I, A>(
    program: HostUtilityProgram,
    arguments: I,
    timeout: Duration,
    shutdown_grace: Duration,
    output_limit: NonZeroUsize,
) -> Result<ProcessRequest, ProcessRequestError>
where
    I: IntoIterator<Item = A>,
    A: Into<OsString>,
{
    let request =
        zoneless_utility_request(program, arguments, timeout, shutdown_grace, output_limit)?;
    Ok(if program == HostUtilityProgram::Ps {
        request.with_environment(ChildEnvironment::TimeZone, "UTC")
    } else {
        request
    })
}

/// [`process_utility_request`], but for the time zone, which is the system's.
fn zoneless_utility_request<I, A>(
    program: HostUtilityProgram,
    arguments: I,
    timeout: Duration,
    shutdown_grace: Duration,
    output_limit: NonZeroUsize,
) -> Result<ProcessRequest, ProcessRequestError>
where
    I: IntoIterator<Item = A>,
    A: Into<OsString>,
{
    let request = ProcessRequest::new(
        ExternalProgram::HostUtility(program),
        arguments,
        PathBuf::from("/"),
        timeout,
        shutdown_grace,
        output_limit,
    )?;
    Ok(if program == HostUtilityProgram::Ps {
        request
            .with_environment(ChildEnvironment::LcAll, "C")
            .with_environment(ChildEnvironment::Path, SYSTEM_HOST_UTILITY_PATH)
    } else {
        request
    })
}

/// Ask `ps` for the start and the command of `process_id`.
fn ps_identity_arguments(process_id: i32) -> [String; 6] {
    let process_id = process_id.to_string();
    ["-p", &process_id, "-o", "lstart=", "-o", "command="].map(str::to_owned)
}

/// Production host for process-identity capture and validated termination.
///
/// It can be made, asked and dropped anywhere, also while the caller's thread
/// drives a runtime: each probe runs in a runtime of its own, on a thread of its
/// own (#10666).
pub struct SystemProcessIdentityHost {
    runner: Box<dyn ExternalProcessRunner>,
    started: Instant,
    /// When every probe ends, on the clock of `started`.
    probes_until: Cell<Option<Duration>>,
}

impl SystemProcessIdentityHost {
    /// Build a host. Its probes don't depend on the current directory.
    #[must_use]
    pub fn new() -> Self {
        Self::with_runner(TokioProcessRunner::new(Arc::new(NoopProcessObserver)))
    }

    /// [`Self::new`], where `runner` runs `ps` and `pgrep`.
    #[must_use]
    pub fn with_runner(runner: impl ExternalProcessRunner + 'static) -> Self {
        Self {
            runner: Box::new(runner),
            started: Instant::now(),
            probes_until: Cell::new(None),
        }
    }

    /// The program process `process_id` runs, as `ps` names it; `None` when it
    /// can't be read.
    #[must_use]
    pub fn program(&self, process_id: i32) -> Option<String> {
        let (_, stdout) = self
            .run_host_utility(
                HostUtilityProgram::Ps,
                &["-p", &process_id.to_string(), "-o", "comm="],
                PROCESS_IDENTITY_PS_TIMEOUT,
            )
            .ok()
            .filter(|(code, _)| *code == 0)?;
        Some(stdout.trim().to_owned()).filter(|program| !program.is_empty())
    }

    /// Whether the bound of the probes leaves any time.
    fn in_time(&self) -> bool {
        self.probes_until
            .get()
            .is_none_or(|until| self.monotonic_now() < until)
    }

    fn pgrep_group_by_program(&self, process_group_id: i32) -> Option<Vec<i32>> {
        let process_group_text = process_group_id.to_string();
        let answer = self
            .host_utility_output(
                HostUtilityProgram::Pgrep,
                &["-g", &process_group_text],
                Duration::from_secs(5),
                ANSWER_LIMIT,
            )
            .ok()?;
        if answer.stdout_truncated() {
            return None;
        }
        match exit_code_and_stdout(&answer) {
            // It names somebody, or its answer can't be trusted.
            Ok((0, stdout)) => {
                let members = parse_pid_list(&stdout);
                let whole = members.len() == stdout.lines().count() && !members.contains(&0);
                (!members.is_empty() && whole).then_some(members)
            }
            // `pgrep` reserves 1 for a successful empty match.
            Ok((1, _)) => Some(Vec::new()),
            Ok(_) | Err(_) => None,
        }
    }

    fn run_host_utility(
        &self,
        program: HostUtilityProgram,
        arguments: &[&str],
        timeout: Duration,
    ) -> Result<(i32, String), ProcessErrorKind> {
        self.host_utility_output(program, arguments, timeout, ANSWER_LIMIT)
            .and_then(|output| exit_code_and_stdout(&output))
    }

    fn host_utility_output(
        &self,
        program: HostUtilityProgram,
        arguments: &[&str],
        timeout: Duration,
        limit: NonZeroUsize,
    ) -> Result<ProcessOutput, ProcessErrorKind> {
        let timeout = self.time_left(timeout)?;
        let request =
            process_utility_request(program, arguments, timeout, Duration::from_secs(1), limit)
                .map_err(|_| ProcessErrorKind::Input)?;
        self.answer(request)
    }

    /// `timeout`, or what the bound of the probes leaves of it.
    fn time_left(&self, timeout: Duration) -> Result<Duration, ProcessErrorKind> {
        let left = self
            .probes_until
            .get()
            .map_or(timeout, |until| until.saturating_sub(self.monotonic_now()));
        if left.is_zero() {
            return Err(ProcessErrorKind::TimedOut);
        }
        Ok(timeout.min(left))
    }

    /// What `ps` prints of `process_id`, its start in the system's time zone. A
    /// lock of `/implement-epic` holds that text alone, so larch's versions
    /// that run side by side must print the same.
    #[must_use]
    pub fn probe_ps_identity_in_system_zone(&self, process_id: i32) -> IdentityProbeOutput {
        let answer = self
            .time_left(PROCESS_IDENTITY_PS_TIMEOUT)
            .and_then(|timeout| {
                zoneless_utility_request(
                    HostUtilityProgram::Ps,
                    ps_identity_arguments(process_id),
                    timeout,
                    Duration::from_secs(1),
                    ANSWER_LIMIT,
                )
                .map_err(|_| ProcessErrorKind::Input)
            })
            .and_then(|request| self.answer(request))
            .and_then(|output| exit_code_and_stdout(&output));
        ps_probe_output(answer, || probe_system_process_birth_identity(process_id))
    }

    fn answer(&self, request: ProcessRequest) -> Result<ProcessOutput, ProcessErrorKind> {
        let runner = &self.runner;
        let run = move || {
            let runtime = LarchRuntime::current_thread().map_err(|_| ProcessErrorKind::Spawn)?;
            runtime
                .block_on(runner.run(request, &Cancellation::new()))
                .map_err(|error| error.kind())
        };
        // The caller's thread may drive a runtime, and allows no second one.
        thread::scope(|scope| {
            let probe = thread::Builder::new().spawn_scoped(scope, run);
            let probe = probe.map_err(|_| ProcessErrorKind::Spawn)?;
            probe.join().map_err(|_| ProcessErrorKind::Wait)?
        })
    }
}

impl Default for SystemProcessIdentityHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessIdentityHost for SystemProcessIdentityHost {
    fn get_pgid(&self, process_id: i32) -> Option<i32> {
        if process_id <= 0 {
            return None;
        }
        getpgid(Some(Pid::from_raw(process_id)))
            .ok()
            .map(Pid::as_raw)
    }

    fn probe_ps_identity(&self, process_id: i32) -> IdentityProbeOutput {
        let arguments = ps_identity_arguments(process_id);
        let answer = self.run_host_utility(
            HostUtilityProgram::Ps,
            &arguments.each_ref().map(String::as_str),
            PROCESS_IDENTITY_PS_TIMEOUT,
        );
        ps_probe_output(answer, || probe_system_process_birth_identity(process_id))
    }

    fn probe_process_birth_identity(&self, process_id: i32) -> ProcessBirthIdentityProbeOutput {
        probe_system_process_birth_identity(process_id)
    }

    fn process_is_zombie(&self, process_id: i32) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(read_process(process_id), Some(Reading::Ended(_)))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = process_id;
            false
        }
    }

    fn pgrep_children(&self, process_id: i32) -> Vec<i32> {
        let process_id_text = process_id.to_string();
        let stdout = self
            .run_host_utility(
                HostUtilityProgram::Pgrep,
                &["-P", &process_id_text],
                Duration::from_secs(5),
            )
            .ok()
            .filter(|(code, _)| *code == 0)
            .map_or_default(|(_, stdout)| stdout);
        parse_pid_list(&stdout)
    }

    fn pgrep_group(&self, process_group_id: i32) -> Vec<i32> {
        self.pgrep_group_checked(process_group_id)
            .unwrap_or_default()
    }

    fn pgrep_group_checked(&self, process_group_id: i32) -> Option<Vec<i32>> {
        #[cfg(target_os = "macos")]
        if let Some(members) = kernel_group_members(process_group_id, &|| self.in_time()) {
            return Some(members);
        }
        self.pgrep_group_by_program(process_group_id)
    }

    fn signal_process(&self, process_id: i32, signal: TerminateSignal) -> bool {
        kill(Pid::from_raw(process_id), to_nix_signal(signal)).is_ok()
    }

    fn signal_group(&self, process_group_id: i32, signal: TerminateSignal) -> bool {
        killpg(Pid::from_raw(process_group_id), to_nix_signal(signal)).is_ok()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn monotonic_now(&self) -> Duration {
        self.started.elapsed()
    }

    fn wall_time_secs(&self) -> f64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64())
    }

    fn bound_probes(&self, until: Option<Duration>) -> Option<Duration> {
        self.probes_until.replace(until)
    }

    fn current_pid(&self) -> i32 {
        i32::try_from(process::id()).unwrap_or(0)
    }

    fn parent_pid(&self) -> i32 {
        getppid().as_raw()
    }

    fn parent_of(&self, process_id: i32) -> Option<i32> {
        if process_id > 0
            && let Some(Reading::Alive(row)) = read_process(process_id)
        {
            return Some(row.ppid);
        }
        let process_id_text = process_id.to_string();
        let (_, stdout) = self
            .run_host_utility(
                HostUtilityProgram::Ps,
                &["-o", "ppid=", "-p", &process_id_text],
                Duration::from_secs(5),
            )
            .ok()?;
        let parent = stdout.trim();
        if parent.is_empty() || !parent.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        parent.parse().ok()
    }

    fn process_table(&self) -> Option<Vec<ProcessRow>> {
        let end = self.monotonic_now() + PROCESS_IDENTITY_PS_TIMEOUT;
        settled_table(every_process_id, read_process, &|| {
            self.in_time() && self.monotonic_now() < end
        })
    }

    fn list_processes(&self) -> Option<Vec<(i32, String)>> {
        read_process_list(|limit| {
            self.host_utility_output(
                HostUtilityProgram::Ps,
                &["-A", "-o", "pid=", "-o", "args="],
                Duration::from_secs(30),
                limit,
            )
        })
    }

    fn resolve_path(&self, path: &str) -> String {
        fs::canonicalize(path).map_or_else(
            |_| path.to_owned(),
            |resolved| resolved.display().to_string(),
        )
    }

    /// The log's directory is its caller's. One that was removed is not made
    /// again, since a session directory would come back with it (#10010).
    fn append_kill_log_line(&self, path: &Path, line: &str) {
        let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
            return;
        };
        let _ = file.write_all(line.as_bytes());
    }

    fn write_identity_file(&self, path: &Path, text: &str) -> Result<(), String> {
        let Some(parent) = path.parent() else {
            return Err("identity path missing parent".to_owned());
        };
        let _ = fs::create_dir_all(parent);
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("identity.json");
        let temp = parent.join(format!("{name}.tmp.{}", process::id()));
        fs::write(&temp, text).map_err(|error| error.to_string())?;
        fs::rename(&temp, path).map_err(|error| {
            let _ = fs::remove_file(&temp);
            error.to_string()
        })
    }

    fn read_identity_file(&self, path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    fn remove_file(&self, path: &Path) {
        let _ = fs::remove_file(path);
    }

    fn is_regular_file(&self, path: &Path) -> bool {
        fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
    }

    fn file_mtime_ns(&self, path: &Path) -> Option<u64> {
        let metadata = fs::metadata(path).ok()?;
        let modified = metadata.modified().ok()?;
        let duration = modified.duration_since(UNIX_EPOCH).ok()?;
        Some(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
    }

    fn read_text_lossy(&self, path: &Path) -> Option<String> {
        fs::read(path)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(unix)]
#[derive(Clone, Debug, Eq, PartialEq)]
struct ProcessGroupAnchor {
    // These identities live only for one owned-child shutdown. Persisted
    // process cleanup remains behind the stricter recorded-identity paths.
    process_id: i32,
    birth_identity: ProcessBirthIdentity,
}

#[cfg(unix)]
#[derive(Clone, Debug, Eq, PartialEq)]
struct DescendantProcessGroup {
    process_group: i32,
    depth: usize,
    anchors: Vec<ProcessGroupAnchor>,
}

#[cfg(unix)]
impl DescendantProcessGroup {
    fn merge(&mut self, other: Self) {
        self.depth = self.depth.max(other.depth);
        for anchor in other.anchors {
            if !self.anchors.contains(&anchor) {
                self.anchors.push(anchor);
            }
        }
    }

    fn has_live_anchor(&self) -> bool {
        self.anchors
            .iter()
            .any(|anchor| anchor_matches_group(anchor, self.process_group))
    }

    fn signal(&self, signal: TerminateSignal) -> io::Result<()> {
        if !self
            .anchors
            .iter()
            .any(|anchor| anchor.process_id == self.process_group)
        {
            return Err(io::Error::other(format!(
                "descendant joined unowned process group {}",
                self.process_group
            )));
        }
        if self.has_live_anchor() {
            return signal_process_group(self.process_group, signal);
        }
        if process_group_exists(self.process_group)? {
            // Never signal a bare PGID after every process that tied it to the
            // owned tree has exited or changed identity.
            return Err(io::Error::other(format!(
                "cannot verify owned descendant process group {}",
                self.process_group
            )));
        }
        Ok(())
    }
}

/// Ephemeral ownership state for one directly spawned Unix process tree.
///
/// Unlike persisted recovery identities, this state never crosses a process
/// or session boundary. It still captures kernel birth identities and refuses
/// a descendant group whose leader was not observed inside the owned tree.
#[cfg(unix)]
pub struct OwnedProcessTree {
    root_process: i32,
    root_group: i32,
    descendant_groups: Vec<DescendantProcessGroup>,
}

#[cfg(unix)]
impl OwnedProcessTree {
    /// Bind a child that was spawned as the leader of its own process group.
    #[must_use]
    pub const fn new(root_process: i32) -> Self {
        Self {
            root_process,
            root_group: root_process,
            descendant_groups: Vec::new(),
        }
    }

    /// Signal every verified descendant group, then the directly owned group.
    ///
    /// # Errors
    ///
    /// Returns the first discovery, identity, or signal error after attempting
    /// every safely identified group and the root group.
    pub fn signal(&mut self, signal: TerminateSignal) -> io::Result<()> {
        let mut first_error = self.refresh_descendant_groups().err();
        for group in &self.descendant_groups {
            if let Err(error) = group.signal(signal)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        if let Err(error) = signal_process_group(self.root_group, signal)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Whether the directly owned group still has a member. An unreadable
    /// answer counts as yes.
    #[must_use]
    pub fn root_group_exists(&self) -> bool {
        process_group_exists(self.root_group).unwrap_or(true)
    }

    fn refresh_descendant_groups(&mut self) -> io::Result<()> {
        let (groups, capture_error) =
            capture_descendant_process_groups(self.root_process, self.root_group);
        for group in groups {
            if let Some(existing) = self
                .descendant_groups
                .iter_mut()
                .find(|existing| existing.process_group == group.process_group)
            {
                if existing.has_live_anchor() {
                    existing.merge(group);
                } else {
                    // A numeric PGID can be reused only after the old group is
                    // empty. Do not let an old leader anchor authorize a new
                    // snapshot whose live members belong to another group.
                    *existing = group;
                }
            } else {
                self.descendant_groups.push(group);
            }
        }
        self.descendant_groups
            .sort_by_key(|group| std::cmp::Reverse(group.depth));
        capture_error.map_or(Ok(()), |error| Err(search_failed(&error)))
    }
}

/// A failed search for processes, whatever its cause, is never a refused signal.
/// Callers repeat a refused signal, and once a process has exited a second search
/// no longer finds its children.
#[cfg(unix)]
fn search_failed(error: &io::Error) -> io::Error {
    io::Error::other(format!("could not find every process to stop: {error}"))
}

#[cfg(unix)]
fn anchor_matches_group(anchor: &ProcessGroupAnchor, process_group: i32) -> bool {
    if probe_system_process_birth_identity(anchor.process_id)
        != ProcessBirthIdentityProbeOutput::Identity(anchor.birth_identity.clone())
    {
        return false;
    }
    if getpgid(Some(Pid::from_raw(anchor.process_id))).map(Pid::as_raw) != Ok(process_group) {
        return false;
    }
    probe_system_process_birth_identity(anchor.process_id)
        == ProcessBirthIdentityProbeOutput::Identity(anchor.birth_identity.clone())
}

#[cfg(unix)]
fn signal_process_group(process_group: i32, signal: TerminateSignal) -> io::Result<()> {
    match killpg(Pid::from_raw(process_group), to_nix_signal(signal)) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(nix::errno::Errno::EPERM) if !process_group_exists(process_group)? => Ok(()),
        Err(error) => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// Whether a process group has a member. On macOS, one that has exited but was not
/// collected yet does not count.
#[cfg(unix)]
fn process_group_exists(process_group: i32) -> io::Result<bool> {
    match kill(Pid::from_raw(-process_group), None) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::EPERM) => Ok(!every_member_exited(process_group)),
        Err(nix::errno::Errno::ESRCH) => Ok(false),
        Err(error) => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// Darwin refuses to signal a group when only exited members are left, just as it
/// does for another user's group. Only the members tell the two apart. An
/// unreadable list proves nothing.
#[cfg(target_os = "macos")]
fn every_member_exited(process_group: i32) -> bool {
    u32::try_from(process_group)
        .ok()
        .and_then(|pgrpid| pids_by_type(ProcFilter::ByProgramGroup { pgrpid }).ok())
        .is_some_and(|members| {
            members
                .into_iter()
                .filter(|member| *member != 0)
                .all(|member| {
                    i32::try_from(member).is_ok_and(|member| {
                        darwin_process_birth_identity(member)
                            == ProcessBirthIdentityProbeOutput::Missing
                    })
                })
        })
}

#[cfg(all(unix, not(target_os = "macos")))]
const fn every_member_exited(_process_group: i32) -> bool {
    false
}

#[cfg(unix)]
fn capture_descendant_process_groups(
    root_process: i32,
    root_group: i32,
) -> (Vec<DescendantProcessGroup>, Option<io::Error>) {
    let mut pending = vec![(root_process, 0_usize)];
    let mut seen = BTreeSet::from([root_process]);
    let mut groups = BTreeMap::<i32, DescendantProcessGroup>::new();
    let mut first_error = None;

    // Snapshot before signaling the root. Once a wrapper exits, its children
    // are reparented and can no longer be discovered from the direct child.
    while let Some((parent, depth)) = pending.pop() {
        let children = match direct_child_process_ids(parent) {
            Ok(children) => children,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                continue;
            }
        };
        for child in children {
            if child <= 0 || !seen.insert(child) {
                continue;
            }
            let child_depth = depth.saturating_add(1);
            pending.push((child, child_depth));
            let (process_group, anchor) = match capture_process_group_anchor(child) {
                Ok(Some(captured)) => captured,
                Ok(None) => continue,
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                    continue;
                }
            };
            if process_group == root_group {
                continue;
            }
            let group = DescendantProcessGroup {
                process_group,
                depth: child_depth,
                anchors: vec![anchor],
            };
            groups
                .entry(process_group)
                .and_modify(|existing| existing.merge(group.clone()))
                .or_insert(group);
        }
    }

    let mut groups = groups.into_values().collect::<Vec<_>>();
    groups.sort_by_key(|group| std::cmp::Reverse(group.depth));
    (groups, first_error)
}

#[cfg(unix)]
fn capture_process_group_anchor(process_id: i32) -> io::Result<Option<(i32, ProcessGroupAnchor)>> {
    let process_group = match getpgid(Some(Pid::from_raw(process_id))) {
        Ok(process_group) => process_group.as_raw(),
        Err(nix::errno::Errno::ESRCH) => return Ok(None),
        Err(error) => return Err(io::Error::from_raw_os_error(error as i32)),
    };
    let birth_identity = match probe_system_process_birth_identity(process_id) {
        ProcessBirthIdentityProbeOutput::Identity(identity) => identity,
        ProcessBirthIdentityProbeOutput::Missing => return Ok(None),
        ProcessBirthIdentityProbeOutput::Unsupported => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot capture descendant process birth identity on this platform",
            ));
        }
        ProcessBirthIdentityProbeOutput::Error => {
            return Err(io::Error::other(
                "cannot capture descendant process birth identity",
            ));
        }
    };
    match getpgid(Some(Pid::from_raw(process_id))) {
        Ok(current_group) if current_group.as_raw() == process_group => Ok(Some((
            process_group,
            ProcessGroupAnchor {
                process_id,
                birth_identity,
            },
        ))),
        Ok(_) => Err(io::Error::other(
            "descendant process group changed during ownership capture",
        )),
        Err(nix::errno::Errno::ESRCH) => Ok(None),
        Err(error) => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

#[cfg(target_os = "macos")]
fn direct_child_process_ids(parent: i32) -> io::Result<Vec<i32>> {
    let parent = u32::try_from(parent)
        .map_err(|_| io::Error::other("parent process id is outside the Darwin pid range"))?;
    let process_ids = pids_by_type(ProcFilter::All)?;
    Ok(process_ids
        .into_iter()
        .filter_map(|process_id| {
            let process_id = i32::try_from(process_id).ok()?;
            let info = pidinfo::<BSDInfo>(process_id, 0).ok()?;
            (info.pbi_ppid == parent).then_some(process_id)
        })
        .collect())
}

#[cfg(target_os = "linux")]
fn direct_child_process_ids(parent: i32) -> io::Result<Vec<i32>> {
    let processes = std::fs::read_dir("/proc")?;
    let mut children = BTreeSet::new();
    for process in processes {
        let process = match process {
            Ok(process) => process,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let Some(process_id) = process
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(stat) = fs::read(process.path().join("stat")) else {
            continue;
        };
        let Some(fields) = fields_in_stat(&stat) else {
            continue;
        };
        let process_parent = fields.get(1).and_then(|value| value.parse::<i32>().ok());
        if process_parent == Some(parent) {
            children.insert(process_id);
        }
    }
    Ok(children.into_iter().collect())
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn direct_child_process_ids(_parent: i32) -> io::Result<Vec<i32>> {
    Ok(Vec::new())
}

pub fn probe_system_process_birth_identity(process_id: i32) -> ProcessBirthIdentityProbeOutput {
    if process_id <= 0 {
        return ProcessBirthIdentityProbeOutput::Missing;
    }
    #[cfg(target_os = "macos")]
    {
        darwin_process_birth_identity(process_id)
    }
    #[cfg(target_os = "linux")]
    {
        linux_process_birth_identity(process_id)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        ProcessBirthIdentityProbeOutput::Unsupported
    }
}

/// Read one `ps` answer. `kernel` asks the kernel for the same process.
fn ps_probe_output(
    answer: Result<(i32, String), ProcessErrorKind>,
    kernel: impl FnOnce() -> ProcessBirthIdentityProbeOutput,
) -> IdentityProbeOutput {
    match answer {
        Ok((0, stdout)) => IdentityProbeOutput::Stdout(stdout),
        Err(ProcessErrorKind::TimedOut) => IdentityProbeOutput::Timeout,
        // POSIX `ps` uses status 1 when it finds no matching process, but also
        // when it fails. Only the kernel's word makes it proof that the PID is
        // absent. Every other failure is unverifiable.
        Ok((1, _)) if kernel() == ProcessBirthIdentityProbeOutput::Missing => {
            IdentityProbeOutput::Missing
        }
        Ok(_) | Err(_) => IdentityProbeOutput::Error,
    }
}

/// The exit code and stdout of a finished host utility.
///
/// One that a signal ended has no exit code. That is a failed probe: 1 would
/// read as the "no matching process" of `ps` and `pgrep`.
fn exit_code_and_stdout(output: &ProcessOutput) -> Result<(i32, String), ProcessErrorKind> {
    let code = output.status().code().ok_or(ProcessErrorKind::Wait)?;
    Ok((code, String::from_utf8_lossy(output.stdout()).into_owned()))
}

/// The stdout of a program that succeeded, or `None` when it is cut short: a
/// row that is missing would read as a process that is gone.
fn whole_stdout(output: &ProcessOutput) -> Option<String> {
    match exit_code_and_stdout(output) {
        Ok((0, stdout)) if !output.stdout_truncated() => Some(stdout),
        _ => None,
    }
}

const fn to_nix_signal(signal: TerminateSignal) -> Signal {
    match signal {
        TerminateSignal::Term => Signal::SIGTERM,
        TerminateSignal::Kill => Signal::SIGKILL,
    }
}

/// Every process with its command line, from what `ask` prints within a limit.
/// `None` when that isn't the whole list.
fn read_process_list(
    ask: impl FnOnce(NonZeroUsize) -> Result<ProcessOutput, ProcessErrorKind>,
) -> Option<Vec<(i32, String)>> {
    let stdout = whole_stdout(&ask(PROCESS_LIST_LIMIT).ok()?)?;
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(process_id_text) = parts.next() else {
            continue;
        };
        if !process_id_text.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(process_id) = process_id_text.parse::<i32>() else {
            continue;
        };
        let command = parts.next().unwrap_or("").trim_start().to_owned();
        rows.push((process_id, command));
    }
    Some(rows)
}

/// What the kernel says of one listed process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Reading {
    Alive(ProcessRow),
    /// It ended and waits to be reaped. It started at this time.
    Ended(i64),
    /// It is gone or just being created.
    Unsettled,
}

/// Every living process, or `None` when somebody may be missing.
///
/// A process may start another one and end before it is read, and the new one is
/// then in no list yet (#10202). So the processes are listed again, and the new
/// ones read, until a list has no new one that is gone, has ended or leads a
/// session. Then whoever lived when that list was made has a row, and was read
/// where it was then or before that:
///
/// - It was new in an earlier list. If it was read alive, it has a row. If it was
///   gone when it was read, it didn't live to be in the last one.
/// - It was new in the last list, and was read alive. It can have left its session
///   since only to lead one of its own, which asks for another list.
///
/// A row stays as it was first read, also when its process has moved or ended
/// since. It is what ties that one, and whoever it has started since, to others. So
/// a table can name somebody who has just ended, and the next one won't.
///
/// Other processes that come and go hold this up only when they are new and end, or
/// lead a session, in the moment between a list and their reading, and that in at
/// least every other list.
///
/// `/proc` gives a list in the order of the numbers and not of one moment: a new
/// process is still to come in it unless the numbers have just started again from
/// the lowest. Two lists in a row have to be as said, on the assumption that this
/// doesn't happen in both: a machine with hardly a free number is not covered.
///
/// A number may have passed to another process between two lists. So everybody is
/// read once more, and when another one has a number by then, as its start time
/// tells, all starts over. Not covered is that this other one is gone again by then.
/// For that its number has to be the next one to be handed out just when it gets
/// free.
///
/// `in_time` tells whether the reading may go on.
fn settled_table(
    list: impl Fn() -> Option<Vec<i32>>,
    read: impl Fn(i32) -> Option<Reading>,
    in_time: &dyn Fn() -> bool,
) -> Option<Vec<ProcessRow>> {
    let read = |process_id| in_time().then(|| read(process_id)).flatten();
    'table: loop {
        let mut known: BTreeMap<i32, Reading> = BTreeMap::new();
        let mut quiet = 0;
        while quiet < 2 {
            quiet += 1;
            for process_id in in_time().then(&list).flatten()? {
                if known.contains_key(&process_id) {
                    continue;
                }
                let reading = read(process_id)?;
                if !matches!(reading, Reading::Alive(row) if row.sid != row.pid) {
                    quiet = 0;
                }
                if reading != Reading::Unsettled {
                    known.insert(process_id, reading);
                }
            }
        }
        let mut rows = Vec::new();
        for (process_id, first) in known {
            let started = match first {
                Reading::Alive(row) => {
                    rows.push(row);
                    row.started
                }
                Reading::Ended(started) => started,
                Reading::Unsettled => continue,
            };
            match read(process_id)? {
                Reading::Alive(ProcessRow { started: now, .. }) | Reading::Ended(now)
                    if now != started =>
                {
                    continue 'table;
                }
                _ => {}
            }
        }
        return Some(rows).filter(|rows| !rows.is_empty());
    }
}

/// One process, or `None` when the kernel doesn't tell.
#[cfg(target_os = "macos")]
fn read_process(process_id: i32) -> Option<Reading> {
    const BEING_CREATED: i8 = 1;
    const ENDED: i8 = 5;
    // `libproc` writes the layout of `<sys/sysctl.h>` down once more.
    const {
        assert!(size_of::<KinfoProc>() == 648);
        assert!(std::mem::offset_of!(KinfoProc, kp_proc.p_stat) == 36);
        assert!(std::mem::offset_of!(KinfoProc, kp_proc.p_pid) == 40);
        assert!(std::mem::offset_of!(KinfoProc, kp_eproc.e_ppid) == 560);
        assert!(std::mem::offset_of!(KinfoProc, kp_eproc.e_pgid) == 564);
    }
    let process = Some(Pid::from_raw(process_id));
    let session = getsid(process);
    // Both calls read the same fields of the kernel's. The first one takes a third of
    // the other's time, and refuses to tell of an ended process or another user's.
    let (state, parent, group, started) = if let Ok(info) = pidinfo::<BSDInfo>(process_id, 0) {
        if i32::try_from(info.pbi_pid) != Ok(process_id) {
            return None;
        }
        let seconds = i64::try_from(info.pbi_start_tvsec).ok()?;
        let microseconds = i64::try_from(info.pbi_start_tvusec).ok()?;
        (
            i8::try_from(info.pbi_status).ok()?,
            i32::try_from(info.pbi_ppid).ok()?,
            i32::try_from(info.pbi_pgid).ok()?,
            seconds * 1_000_000 + microseconds,
        )
    } else {
        let Ok(info) = kproc_info_raw(process_id) else {
            // `libproc` has one error for a process that is gone and for a refusal.
            return (getpgid(process) == Err(Errno::ESRCH)).then_some(Reading::Unsettled);
        };
        if info.kp_proc.p_pid != process_id {
            return None;
        }
        let started = info.kp_proc.p_un;
        (
            info.kp_proc.p_stat,
            info.kp_eproc.e_ppid,
            info.kp_eproc.e_pgid,
            started.tv_sec * 1_000_000 + i64::from(started.tv_usec),
        )
    };
    match (state, session) {
        (ENDED, _) => Some(Reading::Ended(started)),
        (BEING_CREATED, _) | (_, Err(Errno::ESRCH)) => Some(Reading::Unsettled),
        // The same session before and after, so the group is one of it.
        (_, Ok(sid)) if getsid(process) == Ok(sid) => {
            let row = ProcessRow {
                pid: process_id,
                ppid: parent,
                pgid: group,
                sid: sid.as_raw(),
                started,
            };
            Some(Reading::Alive(row))
        }
        // It made one meanwhile, which a process can do only once.
        (_, Ok(_)) => read_process(process_id),
        (_, Err(_)) => None,
    }
}

/// One process, or `None` when the kernel doesn't tell.
#[cfg(not(target_os = "macos"))]
fn read_process(process_id: i32) -> Option<Reading> {
    match fs::read(format!("/proc/{process_id}/stat")) {
        Ok(stat) => reading_in_stat(process_id, &stat),
        // A process that ends between the open and the read gives `ESRCH`.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(nix::libc::ESRCH) =>
        {
            Some(Reading::Unsettled)
        }
        Err(_) => None,
    }
}

/// The fields of `/proc/<pid>/stat` after the program's name. The name is in
/// parentheses and can be any bytes, also half a letter, spaces and `)`.
#[cfg(any(test, not(target_os = "macos")))]
fn fields_in_stat(stat: &[u8]) -> Option<Vec<String>> {
    let stat = String::from_utf8_lossy(stat);
    let (_name, fields) = stat.rsplit_once(") ")?;
    Some(fields.split_whitespace().map(str::to_owned).collect())
}

/// [`read_process`] from `/proc/<pid>/stat`. A process whose first thread alone has
/// ended is alive.
#[cfg(any(test, not(target_os = "macos")))]
fn reading_in_stat(process_id: i32, stat: &[u8]) -> Option<Reading> {
    let fields = fields_in_stat(stat)?;
    let number = |index: usize| fields.get(index)?.parse::<i32>().ok();
    let started = fields.get(19)?.parse().ok()?;
    let row = ProcessRow {
        pid: process_id,
        ppid: number(1)?,
        pgid: number(2)?,
        sid: number(3)?,
        started,
    };
    Some(match fields[0].as_str() {
        "Z" if number(17)? <= 1 => Reading::Ended(started),
        "X" | "x" => Reading::Ended(started),
        // The kernel no longer finds the group of one that is going.
        _ if row.sid < 0 => Reading::Unsettled,
        _ => Reading::Alive(row),
    })
}

/// The number of every process, or `None` when the list may be wrong.
#[cfg(target_os = "macos")]
fn every_process_id() -> Option<Vec<i32>> {
    let mut listed = listed_process_ids(ProcFilter::All)?;
    // The kernel itself has the number 0 and is last in its own list, so a list
    // without it was cut. For `getsid`, 0 is the asking process.
    let whole = listed.contains(&0);
    listed.retain(|process_id| *process_id != 0);
    whole.then_some(listed)
}

/// The number of every process, or `None` when the list may be wrong.
#[cfg(not(target_os = "macos"))]
fn every_process_id() -> Option<Vec<i32>> {
    let mut listed = Vec::new();
    for entry in fs::read_dir("/proc").ok()? {
        let name = entry.ok()?.file_name();
        listed.extend(name.to_str().and_then(|name| name.parse::<i32>().ok()));
    }
    // A list that doesn't even name the asking process is no list of them.
    let own = i32::try_from(process::id()).ok()?;
    listed.contains(&own).then_some(listed)
}

fn parse_pid_list(stdout: &str) -> Vec<i32> {
    let mut process_ids = Vec::new();
    for line in stdout.lines() {
        let raw = line.trim();
        if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        if let Ok(process_id) = raw.parse::<i32>() {
            process_ids.push(process_id);
        }
    }
    process_ids
}

/// What `pgrep -g` answers for `group`, asked of the kernel without a program.
///
/// `None` means that this reading proves nothing, and `pgrep` has to say.
/// `in_time` tells whether the probe may go on.
#[cfg(target_os = "macos")]
fn kernel_group_members(group: i32, in_time: &dyn Fn() -> bool) -> Option<Vec<i32>> {
    // 0 is the asking program's own group for `pgrep`, and `killpg(1)` is everyone.
    if group <= 1 || !in_time() {
        return None;
    }
    let number = u32::try_from(group).ok()?;
    let members = settled_members(
        || listed_process_ids(ProcFilter::ByProgramGroup { pgrpid: number }),
        |process_id| getpgid(Some(Pid::from_raw(process_id))).map(Pid::as_raw),
        group,
        in_time,
    )?;
    if members.is_empty() {
        let nobody = killpg(Pid::from_raw(group), None) == Err(Errno::ESRCH);
        return (nobody && in_time()).then_some(members);
    }
    // `pgrep` leaves out itself and its ancestors, which larch is one of.
    let ancestors = OwnAncestors::read(in_time)?;
    let mut others = Vec::new();
    for member in members {
        if !ancestors.include(member, in_time)? {
            others.push(member);
        }
    }
    others.sort_unstable();
    (!others.is_empty() && in_time()).then_some(others)
}

/// The living members of `group`, once two lists around the look at each member
/// name the same processes.
///
/// The kernel makes each list at one moment. A member may still start another
/// process and end, or leave the group, before it is looked at. The second list
/// then names the new one, and the reading starts again. A process that both
/// lists name, and that `group_of` can't find, has ended and waits to be reaped,
/// or is just being created: a second look after the second list tells them
/// apart.
///
/// A member may end right after it was looked at, so the answer can name one that
/// has just gone. The two lists and the second look are there to leave nobody out;
/// that nobody is left is for the caller to prove.
#[cfg(target_os = "macos")]
fn settled_members(
    list: impl Fn() -> Option<Vec<i32>>,
    group_of: impl Fn(i32) -> nix::Result<i32>,
    group: i32,
    in_time: &dyn Fn() -> bool,
) -> Option<Vec<i32>> {
    let listed = || list().map(|listed| listed.into_iter().collect::<BTreeSet<i32>>());
    let mut before = listed()?;
    for _ in 0..3 {
        let mut members = Vec::new();
        let mut missing = Vec::new();
        let mut left = false;
        for process_id in &before {
            if !in_time() {
                return None;
            }
            match group_of(*process_id) {
                Ok(found) if found == group => members.push(*process_id),
                Ok(_) => left = true,
                Err(Errno::ESRCH) => missing.push(*process_id),
                Err(_) => return None,
            }
        }
        let after = listed()?;
        let ended = missing
            .into_iter()
            .all(|process_id| in_time() && group_of(process_id) == Err(Errno::ESRCH));
        if after == before && !left && ended {
            return Some(members);
        }
        before = after;
    }
    None
}

/// The processes that `filter` names, or `None` when the list may be wrong.
#[cfg(target_os = "macos")]
fn listed_process_ids(filter: ProcFilter) -> Option<Vec<i32>> {
    // `libproc` takes an empty list for a failure when an earlier call left its
    // error behind.
    Errno::clear();
    let listed = pids_by_type(filter).ok()?;
    // The kernel fills the room it is given, so a full list may be a cut one.
    if listed.len() >= listed.capacity() {
        return None;
    }
    listed
        .into_iter()
        .map(|process_id| i32::try_from(process_id).ok())
        .collect()
}

/// This process and those above it, as far as their parents can be read.
#[cfg(target_os = "macos")]
struct OwnAncestors {
    known: BTreeSet<i32>,
    /// The first one whose parent the kernel doesn't tell this user, such as
    /// the `login` of a terminal, which runs as root.
    unread: Option<i32>,
}

#[cfg(target_os = "macos")]
impl OwnAncestors {
    fn read(in_time: &dyn Fn() -> bool) -> Option<Self> {
        let mut known = BTreeSet::from([i32::try_from(process::id()).ok()?]);
        let mut parent = getppid().as_raw();
        while parent > 1 {
            // A number seen before was used again while this went on.
            if !in_time() || !known.insert(parent) {
                return None;
            }
            match pidinfo::<BSDInfo>(parent, 0) {
                Ok(info) => parent = i32::try_from(info.pbi_ppid).ok()?,
                Err(_) => {
                    return Some(Self {
                        known,
                        unread: Some(parent),
                    });
                }
            }
        }
        Some(Self {
            known,
            unread: None,
        })
    }

    fn include(&self, process_id: i32, in_time: &dyn Fn() -> bool) -> Option<bool> {
        if self.known.contains(&process_id) {
            return Some(true);
        }
        self.unread.map_or(Some(false), |unread| {
            is_descendant(unread, process_id, |parent| {
                if !in_time() {
                    return None;
                }
                listed_process_ids(ProcFilter::ByParentProcess {
                    ppid: u32::try_from(parent).ok()?,
                })
            })
        })
    }
}

/// Whether `process_id` is below `ancestor`, by the children of each process.
#[cfg(target_os = "macos")]
fn is_descendant(
    process_id: i32,
    ancestor: i32,
    children_of: impl Fn(i32) -> Option<Vec<i32>>,
) -> Option<bool> {
    let mut seen = BTreeSet::from([ancestor]);
    let mut open = vec![ancestor];
    while let Some(parent) = open.pop() {
        for child in children_of(parent)? {
            if child == process_id {
                return Some(true);
            }
            if seen.insert(child) {
                open.push(child);
            }
        }
    }
    Some(false)
}

#[cfg(target_os = "macos")]
fn darwin_process_birth_identity(process_id: i32) -> ProcessBirthIdentityProbeOutput {
    let info = match libproc::proc_pid::pidinfo::<libproc::bsd_info::BSDInfo>(process_id, 0) {
        Ok(info) => info,
        // `libproc` exposes an error string rather than errno. Confirm an
        // absent PID through `getpgid` so a process that died between probes
        // remains distinct from an unreadable live process and does not turn
        // normal post-SIGTERM confirmation into a probe failure.
        Err(_) if matches!(getpgid(Some(Pid::from_raw(process_id))), Err(Errno::ESRCH)) => {
            return ProcessBirthIdentityProbeOutput::Missing;
        }
        Err(_) => return ProcessBirthIdentityProbeOutput::Error,
    };
    if info.pbi_pid != u32::try_from(process_id).unwrap_or_default() {
        return ProcessBirthIdentityProbeOutput::Error;
    }
    ProcessBirthIdentityProbeOutput::Identity(ProcessBirthIdentity::Darwin {
        seconds: info.pbi_start_tvsec,
        microseconds: info.pbi_start_tvusec,
    })
}

#[cfg(target_os = "linux")]
fn linux_process_birth_identity(process_id: i32) -> ProcessBirthIdentityProbeOutput {
    let stat_path = format!("/proc/{process_id}/stat");
    let stat = match fs::read(stat_path) {
        Ok(value) => value,
        // A process that ends between the open and the read gives `ESRCH`.
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(nix::libc::ESRCH) =>
        {
            return ProcessBirthIdentityProbeOutput::Missing;
        }
        Err(_) => return ProcessBirthIdentityProbeOutput::Error,
    };
    let Some(start_ticks) =
        fields_in_stat(&stat).and_then(|fields| fields.get(19)?.parse::<u64>().ok())
    else {
        return ProcessBirthIdentityProbeOutput::Error;
    };
    let boot_id = match fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        Ok(value) => value.trim().to_owned(),
        Err(_) => return ProcessBirthIdentityProbeOutput::Error,
    };
    let identity = ProcessBirthIdentity::Linux {
        boot_id,
        start_ticks,
    };
    if ProcessBirthIdentity::parse_wire_value(&identity.wire_value()).is_none() {
        return ProcessBirthIdentityProbeOutput::Error;
    }
    ProcessBirthIdentityProbeOutput::Identity(identity)
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod group_member_tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;

    /// Lists to be given one after the other.
    fn lists(lists: &[&[i32]]) -> impl Fn() -> Option<Vec<i32>> {
        let left =
            std::cell::RefCell::new(lists.iter().map(|list| list.to_vec()).collect::<Vec<_>>());
        move || {
            let mut left = left.borrow_mut();
            (!left.is_empty()).then(|| left.remove(0))
        }
    }

    #[test]
    fn an_unsure_reading_of_a_group_is_no_answer() {
        let always = &|| true;
        let group_of = |process_id| match process_id {
            1..=4 => Ok(9),
            5 => Ok(8),
            6 => Err(Errno::EPERM),
            _ => Err(Errno::ESRCH),
        };
        let settled = |given: &[&[i32]]| settled_members(lists(given), group_of, 9, always);
        assert_eq!(settled(&[&[2, 1], &[1, 2]]), Some(vec![1, 2]));
        assert_eq!(settled(&[&[], &[]]), Some(Vec::new()));
        // Ended and not reaped.
        assert_eq!(settled(&[&[1, 7], &[1, 7]]), Some(vec![1]));
        assert_eq!(settled(&[&[1, 5], &[1, 5], &[1, 5], &[1, 5]]), None);
        // 5 left after it had started 3; 7 ended after it had started 4.
        assert_eq!(settled(&[&[1, 5], &[1, 3], &[1, 3]]), Some(vec![1, 3]));
        assert_eq!(settled(&[&[7], &[4], &[4]]), Some(vec![4]));
        // 8 was still being created at the first look.
        let looks = Cell::new(0);
        let created = |process_id| match process_id {
            8 if looks.replace(looks.get() + 1) == 0 => Err(Errno::ESRCH),
            _ => Ok(9),
        };
        assert_eq!(
            settled_members(lists(&[&[1, 8], &[1, 8], &[1, 8]]), created, 9, always),
            Some(vec![1, 8])
        );
        // A refusal, a list that fails, and a group that never settles.
        assert_eq!(settled(&[&[1, 6], &[1, 6]]), None);
        assert_eq!(settled(&[&[1]]), None);
        assert_eq!(settled(&[&[1], &[2], &[3], &[4]]), None);
        // The time ends within the reading.
        let left = Cell::new(1);
        let once = &|| left.replace(0) > 0;
        assert_eq!(
            settled_members(lists(&[&[1, 2], &[1, 2]]), group_of, 9, once),
            None
        );

        let children = |process_id| match process_id {
            2 => Some(vec![3, 4]),
            4 => Some(vec![5]),
            6 => None,
            _ => Some(Vec::new()),
        };
        assert_eq!(is_descendant(5, 2, children), Some(true));
        assert_eq!(is_descendant(5, 3, children), Some(false));
        assert_eq!(is_descendant(5, 6, children), None);
        for no_group in [-5, 0, 1] {
            assert_eq!(kernel_group_members(no_group, always), None, "{no_group}");
        }
    }

    /// Beside `pgrep` itself, for a group of its own through all of its life.
    #[test]
    fn the_kernel_names_the_members_that_pgrep_names() {
        let host = SystemProcessIdentityHost::new();
        // The first line comes once both sleepers have been started.
        let mut leader = process::Command::new("/bin/sh") // lint-subprocess-via-runner: ok a group for a test
            .args(["-c", "sleep 60 & sleep 60 & echo started; wait"])
            .process_group(0)
            .stdout(process::Stdio::piped())
            .spawn()
            .expect("group");
        let group = i32::try_from(leader.id()).expect("pid");
        let mut line = String::new();
        io::BufRead::read_line(
            &mut io::BufReader::new(leader.stdout.take().expect("stdout")),
            &mut line,
        )
        .expect("line");

        let members = host.pgrep_group_by_program(group).expect("pgrep");
        assert_eq!(members.len(), 3, "{members:?}");
        assert_eq!(kernel_group_members(group, &|| true), Some(members));

        signal_process_group(group, TerminateSignal::Kill).expect("kill");
        leader.wait().expect("reap");
        // The sleepers have no parent now, and launchd reaps them soon.
        let until = Instant::now() + Duration::from_secs(20);
        while killpg(Pid::from_raw(group), None) != Err(Errno::ESRCH) {
            assert!(Instant::now() < until, "the group never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(kernel_group_members(group, &|| true), Some(Vec::new()));
        assert_eq!(host.pgrep_group_by_program(group), Some(Vec::new()));
    }

    /// An ended process that nobody has reaped is still named by its parent, but
    /// is no member. The kernel's answer alone doesn't settle that.
    #[test]
    fn a_group_of_an_unreaped_process_alone_is_left_to_pgrep() {
        let host = SystemProcessIdentityHost::new();
        let mut ended = process::Command::new("/usr/bin/true") // lint-subprocess-via-runner: ok a group for a test
            .process_group(0)
            .spawn()
            .expect("group");
        let group = i32::try_from(ended.id()).expect("pid");
        let until = Instant::now() + Duration::from_secs(20);
        while getpgid(Some(Pid::from_raw(group))) != Err(Errno::ESRCH) {
            assert!(Instant::now() < until, "it never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(kernel_group_members(group, &|| true), None);
        assert_eq!(host.pgrep_group_checked(group), Some(Vec::new()));
        ended.wait().expect("reap");
    }

    /// `pgrep` never names itself or its ancestors, so larch's own group shows
    /// neither larch nor what started it.
    #[test]
    fn larch_and_its_ancestors_are_no_members() {
        let host = SystemProcessIdentityHost::new();
        let own = getpgid(None).expect("group").as_raw();
        let members = host.pgrep_group_checked(own).expect("members");
        let me = i32::try_from(process::id()).expect("pid");
        assert!(!members.contains(&me), "{members:?}");
        assert!(!members.contains(&getppid().as_raw()), "{members:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Reading, SystemProcessIdentityHost, exit_code_and_stdout, process_utility_request,
        ps_probe_output,
    };
    use crate::runtime::LarchRuntime;
    use larch_core::{
        ChildEnvironment, HostUtilityProgram, IdentityProbeOutput, ProcessBirthIdentity,
        ProcessBirthIdentityProbeOutput, ProcessErrorKind, ProcessIdentityHost as _, ProcessOutput,
        ProcessStatus,
    };
    use std::{cell::Cell, time::Duration};

    /// Whatever directory and time zone larch runs in (#9944).
    #[test]
    fn process_utilities_run_in_the_root_and_ps_in_one_time_zone() {
        for (program, zone) in [
            (HostUtilityProgram::Ps, Some("UTC")),
            (HostUtilityProgram::Pgrep, None),
        ] {
            let second = std::time::Duration::from_secs(1);
            let request =
                process_utility_request(program, ["-x"], second, second, super::ANSWER_LIMIT)
                    .expect("request");
            assert_eq!(request.working_directory(), std::path::Path::new("/"));
            let given = request
                .environment()
                .iter()
                .find(|(key, _)| *key == ChildEnvironment::TimeZone)
                .and_then(|(_, value)| value.to_str());
            assert_eq!(given, zone);
        }
        assert!(ChildEnvironment::production().all(|key| key != ChildEnvironment::TimeZone));
    }

    #[test]
    fn a_failed_search_is_not_taken_for_a_refused_signal() {
        let denied = std::io::Error::from_raw_os_error(nix::libc::EPERM);
        assert_eq!(
            super::search_failed(&denied).kind(),
            std::io::ErrorKind::Other
        );
    }

    #[test]
    fn a_long_list_of_processes_is_read_whole_and_a_cut_one_not_at_all() {
        // Eight compilers with half a MiB of arguments each.
        let arguments = "a".repeat(512 * 1024);
        let line = format!("rustc {arguments}");
        let list = (1..=8).fold(String::new(), |list, pid| list + &format!("{pid} {line}\n"));
        let printed = |limit: usize| {
            ProcessOutput::new(
                ProcessStatus::new(true, Some(0)),
                list.as_bytes()[..limit.min(list.len())].to_vec(),
                Vec::new(),
                limit < list.len(),
                false,
            )
        };
        let read = super::read_process_list(|limit| Ok(printed(limit.get()))).expect("whole");
        assert_eq!(read.len(), 8);
        assert_eq!(read[7], (8, line));
        assert_eq!(
            super::read_process_list(|_| Ok(printed(list.len() - 1))),
            None
        );
    }

    /// A living process `pid` in session `sid`.
    fn alive(pid: i32, sid: i32) -> (i32, Reading) {
        let row = larch_core::ProcessRow {
            pid,
            ppid: 1,
            pgid: sid,
            sid,
            started: 5,
        };
        (pid, Reading::Alive(row))
    }

    /// The same number, of a process that started later.
    fn later(pid: i32, sid: i32) -> (i32, Reading) {
        let row = larch_core::ProcessRow {
            pid,
            ppid: 1,
            pgid: sid,
            sid,
            started: 6,
        };
        (pid, Reading::Alive(row))
    }

    const fn gone(pid: i32) -> (i32, Reading) {
        (pid, Reading::Unsettled)
    }

    const fn ended(pid: i32) -> (i32, Reading) {
        (pid, Reading::Ended(5))
    }

    type Round<'a> = &'a [(i32, Reading)];

    /// The PIDs of the table when what the kernel lists and says is as in one of
    /// `rounds` after each list, the last one again and again, and the number of
    /// lists, at most 50. Whoever is in no list is gone.
    fn table(rounds: &[Round<'_>]) -> (Option<Vec<i32>>, usize) {
        let (rows, lists) = rows(rounds);
        let pids = rows.map(|rows| rows.iter().map(|row| row.pid).collect());
        (pids, lists)
    }

    /// The sessions in the rows of [`table`].
    fn sessions(rounds: &[Round<'_>]) -> Vec<i32> {
        let rows = rows(rounds).0.expect("table");
        rows.iter().map(|row| row.sid).collect()
    }

    fn rows(rounds: &[Round<'_>]) -> (Option<Vec<larch_core::ProcessRow>>, usize) {
        let made = Cell::new(0);
        let round = || rounds[(made.get() - 1).min(rounds.len() - 1)];
        let rows = super::settled_table(
            || {
                made.set(made.get() + 1);
                Some(round().iter().map(|(pid, _)| *pid).collect())
            },
            |pid| {
                let listed = round().iter().find(|(listed, _)| *listed == pid);
                Some(listed.map_or(Reading::Unsettled, |(_, reading)| *reading))
            },
            &|| made.get() < 50,
        );
        (rows, made.get())
    }

    /// The supervisor leads session 10 and lives on, whatever its work does.
    #[test]
    fn whoever_lives_at_the_last_list_is_in_the_table() {
        let leader = alive(10, 10);
        // The first list has a new leader in any case.
        assert_eq!(table(&[&[leader, alive(20, 10)]]), (Some(vec![10, 20]), 3));
        // Each of a chain has started the next one and ended when it is read, or
        // waits for its reaper, until one is met alive (#10202).
        let last: Round<'_> = &[leader, alive(23, 10)];
        for (first, second) in [(gone(21), gone(22)), (ended(21), ended(22))] {
            let chain: [Round<'_>; 3] = [&[leader, first], &[leader, second], last];
            assert_eq!(table(&chain), (Some(vec![10, 23]), 4));
        }
        // One that was read alive is gone at the last list, or after it. It may
        // have started another one, so it is not dropped.
        for end in [&[leader][..], &[leader, gone(21)], &[leader, ended(21)]] {
            let chain: [Round<'_>; 2] = [&[leader, alive(21, 10)], end];
            assert_eq!(table(&chain), (Some(vec![10, 21]), 3));
        }
        // One made a session of its own after it had started the next one. The row
        // that names its first session stays, and is enough.
        let chain: [Round<'_>; 2] = [
            &[leader, alive(21, 10)],
            &[leader, alive(21, 21), alive(23, 10)],
        ];
        assert_eq!(table(&chain), (Some(vec![10, 21, 23]), 3));
        assert_eq!(sessions(&chain), [10, 10, 10]);
        // A new one that did so asks for another list.
        let chain: [Round<'_>; 3] = [
            &[leader],
            &[leader, alive(21, 21)],
            &[leader, alive(21, 21), alive(23, 10)],
        ];
        assert_eq!(table(&chain), (Some(vec![10, 21, 23]), 4));
        // Its number was another process's, alive or ended, in the first list. All
        // starts over, so that no number has two rows.
        for (old, new) in [(alive(23, 1), later(23, 10)), (ended(23), later(23, 10))] {
            let chain: [Round<'_>; 2] = [&[leader, old], &[leader, new]];
            assert_eq!(table(&chain), (Some(vec![10, 23]), 6));
            assert_eq!(sessions(&chain), [10, 10]);
        }
        // Or that one has ended by then.
        let chain: [Round<'_>; 4] = [
            &[leader, alive(23, 1)],
            &[leader],
            &[leader, (23, Reading::Ended(6))],
            &[leader, alive(24, 10)],
        ];
        assert_eq!(table(&chain), (Some(vec![10, 24]), 6));
        // A list missed the next one, as the numbers started again.
        let chain: [Round<'_>; 2] = [&[leader], &[leader, alive(2, 10)]];
        assert_eq!(table(&chain), (Some(vec![2, 10]), 3));
        // Also when one that is gone had started the chain that it missed.
        let chain: [Round<'_>; 3] = [&[leader, gone(31)], &[leader], &[leader, alive(2, 10)]];
        assert_eq!(table(&chain), (Some(vec![2, 10]), 3));
        // Also when no leader of a session can be seen.
        let chain: [Round<'_>; 2] = [&[alive(20, 1)], &[alive(20, 1), alive(2, 10)]];
        assert_eq!(table(&chain), (Some(vec![2, 20]), 2));
    }

    /// Processes that start and end all the time, as on a busy machine, hold a
    /// table up only when at least every other list has a new one that ends before
    /// its reading.
    #[test]
    fn others_that_come_and_go_do_not_hold_the_table_up() {
        let init = alive(1, 1);
        let busy = |per_round: &dyn Fn(i32) -> Vec<(i32, Reading)>| {
            let rounds: Vec<Vec<(i32, Reading)>> = (0..50)
                .map(|round| [vec![init], per_round(100 + 10 * round)].concat())
                .collect();
            table(&rounds.iter().map(Vec::as_slice).collect::<Vec<_>>())
        };
        let settles = |others: &dyn Fn(i32) -> Vec<(i32, Reading)>| busy(others).1;
        // New ones at each list, while those of the list before are gone.
        assert_eq!(settles(&|own| vec![gone(own - 10), alive(own, 1)]), 3);
        assert_eq!(settles(&|own| vec![ended(own - 10), alive(own, 1)]), 3);
        // New sessions, and new ones that end at once, in all lists up to the
        // seventh.
        let until = |own: i32, other: (i32, Reading)| {
            let calm = own > 160;
            if calm { vec![] } else { vec![other] }
        };
        assert_eq!(settles(&|own| until(own, alive(own, own))), 9);
        assert_eq!(settles(&|own| until(own, gone(own))), 9);
        // Without an end to it, nothing is proven.
        assert_eq!(busy(&|own| vec![gone(own)]), (None, 50));
    }

    #[test]
    fn a_table_that_cannot_be_read_whole_and_in_time_is_none() {
        let (_, reading) = alive(20, 10);
        let given = |list: Option<Vec<i32>>, reading| {
            super::settled_table(|| list.clone(), |_| reading, &|| true)
        };
        assert_eq!(given(None, Some(reading)), None);
        assert_eq!(given(Some(vec![20]), None), None);
        assert_eq!(given(Some(vec![]), None), None);
        // The time is asked for before both lists and both readings.
        for (asked, whole) in [(0, false), (1, false), (3, false), (4, true)] {
            let left = Cell::new(asked);
            let in_time = || left.replace(left.get() - 1) > 0;
            let rows = super::settled_table(|| Some(vec![20]), |_| Some(reading), &in_time);
            assert_eq!(rows.is_some(), whole, "{asked}");
        }
    }

    /// The kernel cuts a name after 15 bytes, also in the middle of a letter. The
    /// symlink's name becomes the program's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_whose_name_is_no_text_is_found_and_known() {
        use std::os::unix::ffi::OsStrExt as _;

        let place = tempfile::tempdir().expect("place");
        let name = std::ffi::OsStr::from_bytes(b"cut-in-a-lette\xc3\xa9");
        let program = place.path().join(name);
        std::os::unix::fs::symlink("/bin/sleep", &program).expect("symlink");
        let mut child = std::process::Command::new(&program) // lint-subprocess-via-runner: ok the test needs a real process with such a name
            .arg("60")
            .spawn()
            .expect("sleep");
        let process_id = i32::try_from(child.id()).expect("pid");
        // The spawn can return before the kernel has given the process its name.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let stat = loop {
            let stat = std::fs::read(format!("/proc/{process_id}/stat"));
            let is_named = (stat.as_ref()).is_ok_and(|stat| std::str::from_utf8(stat).is_err());
            if is_named || std::time::Instant::now() > deadline {
                break stat;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let identity = super::probe_system_process_birth_identity(process_id);
        let own = i32::try_from(std::process::id()).expect("pid");
        let children = super::direct_child_process_ids(own);
        child.kill().expect("kill");
        child.wait().expect("wait");
        assert!(std::str::from_utf8(&stat.expect("stat")).is_err());
        assert!(
            matches!(identity, ProcessBirthIdentityProbeOutput::Identity(_)),
            "{identity:?}"
        );
        assert!(children.expect("children").contains(&process_id));
    }

    #[test]
    fn a_stat_line_of_linux_tells_the_living_from_the_ended() {
        let line = |state: &str, session: i32, threads: u32| {
            let line = format!("{state} 7 9 {session} 0 -1 0 0 0 0 0 0 0 0 0 20 0 {threads} 0 5 0");
            // A name can hold what follows a name, and end in half a letter.
            super::reading_in_stat(20, &[b"20 (a) Z (b\xc3) ", line.as_bytes()].concat())
        };
        let row = larch_core::ProcessRow {
            pid: 20,
            ppid: 7,
            pgid: 9,
            sid: 10,
            started: 5,
        };
        let living = Some(Reading::Alive(row));
        assert_eq!(line("S", 10, 1), living);
        // Its first thread alone has ended.
        assert_eq!(line("Z", 10, 2), living);
        assert_eq!(line("Z", 10, 1), Some(Reading::Ended(5)));
        assert_eq!(line("X", -1, 0), Some(Reading::Ended(5)));
        assert_eq!(line("R", -1, 0), Some(Reading::Unsettled));
        assert_eq!(super::reading_in_stat(20, b"20 (a) S 7 9"), None);
    }

    /// The kernel's own answers: this process, and a child that ended and that
    /// nobody has reaped yet.
    #[test]
    fn the_table_of_this_machine_has_the_living_and_not_the_unreaped() {
        let own = i32::try_from(std::process::id()).expect("pid");
        let mut child = std::process::Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the fixture needs a child that nothing collects
            .arg("60")
            .spawn()
            .expect("child");
        let pid = i32::try_from(child.id()).expect("pid");
        let host = SystemProcessIdentityHost::new();
        let find = |pid: i32| {
            let rows = host.process_table().expect("table");
            rows.into_iter().find(|row| row.pid == pid)
        };
        let row = find(pid).expect("child");
        assert_eq!(row.ppid, own);
        let itself = find(own).expect("itself");
        assert_eq!((itself.pgid, itself.sid), (row.pgid, row.sid));
        assert_eq!(itself.ppid, host.parent_pid());
        assert_eq!(host.parent_of(pid), Some(own));
        #[cfg(target_os = "macos")]
        {
            // The kernel's other call says the same. It alone tells of the first
            // process, which is another user's.
            let info = libproc::proc_pid::kproc_info_raw(pid).expect("the other call");
            let started = info.kp_proc.p_un;
            assert_eq!(
                row.started,
                started.tv_sec * 1_000_000 + i64::from(started.tv_usec)
            );
            assert_eq!(
                (row.ppid, row.pgid),
                (info.kp_eproc.e_ppid, info.kp_eproc.e_pgid)
            );
            assert_eq!(find(1).expect("the first process").ppid, 0);
        }
        child.kill().expect("kill");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while find(pid).is_some() {
            assert!(std::time::Instant::now() < deadline, "still in the table");
        }
        assert_eq!(super::read_process(pid), Some(Reading::Ended(row.started)));
        child.wait().expect("collect");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_group_whose_members_all_exited_is_gone_before_they_are_collected() {
        use std::{os::unix::process::CommandExt as _, process::Command};

        let mut child = Command::new("/bin/sleep") // lint-subprocess-via-runner: ok the fixture needs a child that nothing collects
            .arg("60")
            .process_group(0)
            .spawn()
            .expect("group");
        let group = i32::try_from(child.id()).expect("process id");
        assert!(super::process_group_exists(group).expect("running group"));
        assert!(!super::every_member_exited(group));
        super::signal_process_group(group, super::TerminateSignal::Kill).expect("kill");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while super::process_group_exists(group).expect("exited group") {
            assert!(std::time::Instant::now() < deadline, "still running");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Nothing has collected the child, so Darwin still refuses the signal.
        let raw = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), None);
        assert_eq!(raw, Err(nix::errno::Errno::EPERM));
        super::signal_process_group(group, super::TerminateSignal::Kill).expect("nothing left");
        child.wait().expect("collect");
    }

    #[test]
    fn an_empty_ps_answer_means_a_missing_process_only_when_the_kernel_agrees() {
        let running = ProcessBirthIdentityProbeOutput::Identity(ProcessBirthIdentity::Darwin {
            seconds: 1,
            microseconds: 1,
        });
        for (kernel, expected) in [
            (
                ProcessBirthIdentityProbeOutput::Missing,
                IdentityProbeOutput::Missing,
            ),
            (running, IdentityProbeOutput::Error),
            (
                ProcessBirthIdentityProbeOutput::Error,
                IdentityProbeOutput::Error,
            ),
        ] {
            assert_eq!(ps_probe_output(Ok((1, String::new())), || kernel), expected);
        }
    }

    #[test]
    fn a_host_utility_ended_by_a_signal_is_a_failed_probe_not_an_empty_answer() {
        let finished = |code| {
            ProcessOutput::new(
                ProcessStatus::new(false, code),
                Vec::new(),
                Vec::new(),
                false,
                false,
            )
        };
        assert_eq!(
            exit_code_and_stdout(&finished(Some(1))),
            Ok((1, String::new()))
        );
        assert_eq!(
            exit_code_and_stdout(&finished(None)),
            Err(ProcessErrorKind::Wait)
        );
    }

    #[test]
    fn a_probe_past_its_bound_has_failed_and_proves_nothing() {
        let host = SystemProcessIdentityHost::new();
        let own = host.current_pid();
        assert_eq!(host.bound_probes(Some(Duration::ZERO)), None);
        assert_eq!(host.probe_ps_identity(own), IdentityProbeOutput::Timeout);
        assert_eq!(host.process_table(), None);
        assert_eq!(host.pgrep_group_checked(own), None);
        assert_eq!(host.bound_probes(None), Some(Duration::ZERO));
        assert!(host.process_table().is_some());
    }

    #[test]
    fn a_host_is_made_asked_and_dropped_within_a_runtime() {
        let own = || {
            let host = SystemProcessIdentityHost::new();
            host.probe_ps_identity(host.current_pid())
        };
        let apart = own();
        assert!(matches!(apart, IdentityProbeOutput::Stdout(_)));
        for runtime in [LarchRuntime::new(), LarchRuntime::current_thread()] {
            let runtime = runtime.expect("a runtime");
            assert_eq!(runtime.block_on(async { own() }), apart);
        }
    }

    #[test]
    fn a_process_table_cut_short_is_refused_though_its_rows_parse() {
        let answer = |code, truncated| {
            super::whole_stdout(&ProcessOutput::new(
                ProcessStatus::new(code == 0, Some(code)),
                b"6 5 6 S\n".to_vec(),
                Vec::new(),
                truncated,
                false,
            ))
        };
        assert_eq!(answer(0, false), Some("6 5 6 S\n".to_owned()));
        assert_eq!(answer(0, true), None);
        assert_eq!(answer(1, false), None);
    }
}
