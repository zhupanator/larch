//! Concrete process-identity host using nix signals and allowlisted `ps`/`pgrep`.

use crate::{
    process::{NoopProcessObserver, TokioProcessRunner},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ExternalProgram, HostUtilityProgram,
    IdentityProbeOutput, Members, PROCESS_IDENTITY_PS_TIMEOUT, ProcessBirthIdentity,
    ProcessBirthIdentityProbeOutput, ProcessErrorKind, ProcessIdentityHost, ProcessOutput,
    ProcessRequest, ProcessRow, TerminateSignal,
};

const SYSTEM_HOST_UTILITY_PATH: &str = "/usr/bin:/bin";
#[cfg(target_os = "macos")]
use nix::errno::Errno;
use nix::{
    sys::signal::{Signal, kill, killpg},
    unistd::{Pid, getpgid, getppid, getsid},
};
use std::{
    cell::Cell,
    env, fs,
    io::{self, Write as _},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process,
    sync::Arc,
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
/// How long the kernel may be asked for the members of sessions and groups. It
/// is over long before every number was handed out once more.
const MEMBERS_TIMEOUT: Duration = Duration::from_millis(500);

#[cfg(unix)]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(target_os = "macos")]
use libproc::{
    bsd_info::BSDInfo,
    kinfo::KinfoProc,
    proc_pid::{kproc_info_raw, pidinfo},
    processes::{ProcFilter, pids_by_type},
};

/// Production host for process-identity capture and validated termination.
pub struct SystemProcessIdentityHost {
    runtime: LarchRuntime,
    runner: TokioProcessRunner,
    working_directory: PathBuf,
    started: Instant,
    /// When every probe ends, on the clock of `started`.
    probes_until: Cell<Option<Duration>>,
}

impl SystemProcessIdentityHost {
    /// Build a host bound to the current working directory.
    ///
    /// # Panics
    ///
    /// Panics when the Tokio runtime cannot be created.
    #[must_use]
    pub fn new() -> Self {
        Self {
            runtime: LarchRuntime::new().expect("tokio runtime"),
            runner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            working_directory: env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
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
        let left = self
            .probes_until
            .get()
            .map_or(timeout, |until| until.saturating_sub(self.monotonic_now()));
        if left.is_zero() {
            return Err(ProcessErrorKind::TimedOut);
        }
        let timeout = timeout.min(left);
        let request = ProcessRequest::new(
            ExternalProgram::HostUtility(program),
            arguments.iter().map(|argument| (*argument).to_owned()),
            self.working_directory.clone(),
            timeout,
            Duration::from_secs(1),
            limit,
        )
        .map_err(|_| ProcessErrorKind::Input)?;
        // `lstart` is persisted in session-setup markers and must remain
        // parseable when reconciling legacy PID-only markers.
        // Session setup and parity isolation both scrub `PATH`. Process
        // identity is a closed host-utility operation, so resolve `ps` only
        // through the platform system directories rather than weakening
        // PID-reuse protection when the caller supplies a partial path.
        let request = if program == HostUtilityProgram::Ps {
            request
                .with_environment(ChildEnvironment::LcAll, "C")
                .with_environment(ChildEnvironment::Path, SYSTEM_HOST_UTILITY_PATH)
        } else {
            request
        };
        let cancellation = Cancellation::new();
        self.runtime
            .block_on(self.runner.run(request, &cancellation))
            .map_err(|error| error.kind())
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
        let process_id_text = process_id.to_string();
        let answer = self.run_host_utility(
            HostUtilityProgram::Ps,
            &["-p", &process_id_text, "-o", "lstart=", "-o", "command="],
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
            matches!(live_process(process_id), Some(Err(MemberReading::Ended(_))))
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
        let answer = self.host_utility_output(
            HostUtilityProgram::Ps,
            &[
                "-A", "-o", "pid=", "-o", "ppid=", "-o", "pgid=", "-o", "stat=",
            ],
            PROCESS_IDENTITY_PS_TIMEOUT,
            ANSWER_LIMIT,
        );
        parse_process_table(&whole_stdout(&answer.ok()?)?, |process_id| {
            getsid(Some(Pid::from_raw(process_id))).map(Pid::as_raw)
        })
    }

    fn members_checked(&self, sessions: &BTreeSet<i32>, groups: &BTreeSet<i32>) -> Members {
        let end = self.monotonic_now().saturating_add(MEMBERS_TIMEOUT);
        let homes: BTreeMap<i32, i32> = groups
            .iter()
            .filter_map(|group| Some((*group, session_of_group(*group)?)))
            .collect();
        let mut searched = sessions.clone();
        searched.extend(homes.values());
        let mut members = every_member(
            every_process_id,
            |process_id| read_member(process_id, &searched, groups),
            &|| self.in_time() && self.monotonic_now() < end,
        );
        members.whole &= groups
            .iter()
            .all(|group| group_is_told(*group, &homes, &members.rows, group_is_empty));
        members.rows.retain(|row| row.is_member(sessions, groups));
        members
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
        let Ok(stat) = std::fs::read_to_string(process.path().join("stat")) else {
            continue;
        };
        let Some((_command, fields)) = stat.rsplit_once(") ") else {
            continue;
        };
        let process_parent = fields
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<i32>().ok());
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

/// Read `ps` rows of pid, ppid, pgid and state, with each session from
/// `session_of`. An exited, unreaped process and one that went since have none.
/// A row out of form or a session that cannot be read leaves no table.
fn parse_process_table(
    stdout: &str,
    session_of: impl Fn(i32) -> nix::Result<i32>,
) -> Option<Vec<ProcessRow>> {
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [process, parent, group, state] = fields[..] else {
            return None;
        };
        let pid = process.parse().ok()?;
        // Linux gives `Zl` for a process whose first thread alone has ended.
        let sid = if state.starts_with('Z') && !state.contains('l') {
            None
        } else {
            match session_of(pid) {
                Ok(sid) => Some(sid),
                Err(nix::errno::Errno::ESRCH) => None,
                Err(_) => return None,
            }
        };
        rows.push(ProcessRow {
            pid,
            ppid: parent.parse().ok()?,
            pgid: group.parse().ok()?,
            sid,
        });
    }
    (!rows.is_empty()).then_some(rows)
}

/// What the kernel says of one listed process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MemberReading {
    Member(ProcessRow),
    /// It is alive in this session and group, which weren't asked for. The leader
    /// of a session started at this time.
    Other(i32, i32, Option<(i64, i64)>),
    /// It ended and waits to be reaped. It started at this time.
    Ended((i64, i64)),
    /// It is gone or just being created, or it changed between two questions.
    Unsettled,
}

/// Every living member, and whether nobody can be missing.
///
/// A process may start another one and end before it is read, and the new one is
/// then in no list yet. So everybody is listed and read again, until two passes
/// in a row find the same processes, each just as the pass before did. Then nobody is
/// missing in a session that was asked for:
///
/// Say it has a member all the time, though never the same one for long. The one
/// that lives when the list is made is in it. If it isn't read as a member, it is
/// one of these, and none of them is as in the pass before:
///
/// - Gone. That is never like before.
/// - Ended. The pass before had read it alive, or another process with its number.
/// - In a session of its own by now: no process can go to another one. The pass
///   before had read it in the first session, or another process, with another
///   start.
/// - A later process with its number. Then two processes got this number since the
///   pass before, so the numbers were handed out all the way round in between.
///
/// That holds for a list of one moment. Linux gives `/proc` in the order of the
/// numbers. A new process has a higher one than its parent and is still to come,
/// unless the numbers have just started again from the lowest.
///
/// So a miss takes numbers that start again in each of the last two passes, with
/// all other processes the same ones. A pass takes milliseconds. Only a machine
/// that has hardly a free number left could do that, and is not covered.
///
/// The members of a group can come and go between the groups of a session, so
/// nobody being found in one proves nothing here: see [`group_is_told`].
///
/// `in_time` tells whether the reading may go on.
fn every_member(
    list: impl Fn() -> Option<Vec<i32>>,
    read: impl Fn(i32) -> Option<MemberReading>,
    in_time: &dyn Fn() -> bool,
) -> Members {
    let mut before = BTreeMap::new();
    let mut alike = 0;
    while alike < 2 {
        let Some(now) = read_everybody(&list, &read, in_time) else {
            break;
        };
        let settled = now == before && !now.values().any(|one| *one == MemberReading::Unsettled);
        alike = if settled { alike + 1 } else { 0 };
        before = now;
    }
    let rows = before.into_values().filter_map(|reading| match reading {
        MemberReading::Member(row) => Some(row),
        _ => None,
    });
    Members {
        rows: rows.collect(),
        whole: alike == 2,
    }
}

/// One pass of [`every_member`], or `None` when it can't be finished.
fn read_everybody(
    list: impl Fn() -> Option<Vec<i32>>,
    read: impl Fn(i32) -> Option<MemberReading>,
    in_time: &dyn Fn() -> bool,
) -> Option<BTreeMap<i32, MemberReading>> {
    let read = |process_id| {
        in_time()
            .then(|| read(process_id))
            .flatten()
            .map(|reading| (process_id, reading))
    };
    let listed = in_time().then(&list).flatten()?;
    let readings = listed.into_iter().map(read).collect::<Option<_>>();
    readings.filter(|_| in_time())
}

/// Whether process `process_id` is in one of `sessions` or `groups`, or `None`
/// when the kernel doesn't tell.
fn read_member(
    process_id: i32,
    sessions: &BTreeSet<i32>,
    groups: &BTreeSet<i32>,
) -> Option<MemberReading> {
    let process = Some(Pid::from_raw(process_id));
    let place = || Ok((getsid(process)?.as_raw(), getpgid(process)?.as_raw()));
    let (session, group) = match place() {
        Ok(place) => place,
        Err(nix::errno::Errno::ESRCH) => {
            let ended = live_process(process_id)?.err();
            return Some(ended.unwrap_or(MemberReading::Unsettled));
        }
        Err(_) => return None,
    };
    if !sessions.contains(&session) && !groups.contains(&group) {
        let started = if session == process_id {
            match live_process(process_id)? {
                Ok(live) => Some(live.started),
                Err(reading) => return Some(reading),
            }
        } else {
            None
        };
        return Some(MemberReading::Other(session, group, started));
    }
    let parent = match live_process(process_id)? {
        Ok(live) => live.parent,
        Err(reading) => return Some(reading),
    };
    // It may have made a group or a session of its own meanwhile.
    Some(if place() == Ok((session, group)) {
        MemberReading::Member(ProcessRow {
            pid: process_id,
            ppid: parent,
            pgid: group,
            sid: Some(session),
        })
    } else {
        MemberReading::Unsettled
    })
}

/// Whether it is certain that `rows` name a member of the group or that it has
/// none. Its members can take turns, so that each is read elsewhere. So its
/// session in `homes` must be empty, or the kernel must say in one answer that
/// the group `is_empty`.
fn group_is_told(
    group: i32,
    homes: &BTreeMap<i32, i32>,
    rows: &[ProcessRow],
    is_empty: impl Fn(i32) -> bool,
) -> bool {
    rows.iter().any(|row| row.pgid == group)
        || homes
            .get(&group)
            .is_some_and(|home| rows.iter().all(|row| row.sid != Some(*home)))
        || is_empty(group)
}

/// The session of a group, if somebody in it tells. On Linux that can be one that
/// has ended and that nobody reaps.
fn session_of_group(group: i32) -> Option<i32> {
    every_process_id()?.into_iter().find_map(|process_id| {
        let process = Some(Pid::from_raw(process_id));
        let is_member = || getpgid(process).is_ok_and(|current| current.as_raw() == group);
        let session = is_member().then(|| getsid(process).ok()).flatten()?;
        is_member().then_some(session.as_raw())
    })
}

/// Whether the kernel, asked once, finds nobody in the group.
fn group_is_empty(group: i32) -> bool {
    group > 1 && killpg(Pid::from_raw(group), None) == Err(nix::errno::Errno::ESRCH)
}

/// What the kernel says of a live process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Live {
    parent: i32,
    started: (i64, i64),
}

/// A live process, or what else the process is. `None` when the kernel doesn't
/// tell.
#[cfg(target_os = "macos")]
fn live_process(process_id: i32) -> Option<Result<Live, MemberReading>> {
    const BEING_CREATED: i8 = 1;
    const ENDED: i8 = 5;
    // `libproc` writes the layout of `<sys/sysctl.h>` down once more.
    const {
        assert!(size_of::<KinfoProc>() == 648);
        assert!(std::mem::offset_of!(KinfoProc, kp_proc.p_stat) == 36);
        assert!(std::mem::offset_of!(KinfoProc, kp_proc.p_pid) == 40);
        assert!(std::mem::offset_of!(KinfoProc, kp_eproc.e_ppid) == 560);
    }
    let Ok(info) = kproc_info_raw(process_id) else {
        // `libproc` has one error for a process that is gone and for a refusal.
        let gone = getpgid(Some(Pid::from_raw(process_id))) == Err(Errno::ESRCH);
        return gone.then_some(Err(MemberReading::Unsettled));
    };
    if info.kp_proc.p_pid != process_id {
        return None;
    }
    let started = info.kp_proc.p_un;
    let started = (started.tv_sec, started.tv_usec.into());
    Some(match info.kp_proc.p_stat {
        ENDED => Err(MemberReading::Ended(started)),
        BEING_CREATED => Err(MemberReading::Unsettled),
        _ => Ok(Live {
            parent: info.kp_eproc.e_ppid,
            started,
        }),
    })
}

/// A live process, or what else the process is. `None` when the kernel doesn't
/// tell.
#[cfg(not(target_os = "macos"))]
fn live_process(process_id: i32) -> Option<Result<Live, MemberReading>> {
    match fs::read_to_string(format!("/proc/{process_id}/stat")) {
        Ok(stat) => live_in_stat(&stat),
        // A process that ends between the open and the read gives `ESRCH`.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(nix::libc::ESRCH) =>
        {
            Some(Err(MemberReading::Unsettled))
        }
        Err(_) => None,
    }
}

/// [`live_process`] from the text of `/proc/<pid>/stat`. The program's name may
/// itself contain `)`. A process whose first thread alone has ended is alive.
#[cfg(any(test, not(target_os = "macos")))]
fn live_in_stat(stat: &str) -> Option<Result<Live, MemberReading>> {
    let (_, fields) = stat.rsplit_once(") ")?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    let threads: u32 = fields.get(17)?.parse().ok()?;
    let started = (fields.get(19)?.parse().ok()?, 0);
    let ended = match fields[0] {
        "Z" => threads <= 1,
        state => matches!(state, "X" | "x"),
    };
    if ended {
        return Some(Err(MemberReading::Ended(started)));
    }
    let parent = fields[1].parse().ok()?;
    Some(Ok(Live { parent, started }))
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
    let stat = match fs::read_to_string(stat_path) {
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
    // `comm` is parenthesized and may itself contain whitespace or `)`, so
    // split from the final delimiter before indexing fields 3 through 22.
    let Some((_comm, fields)) = stat.rsplit_once(") ") else {
        return ProcessBirthIdentityProbeOutput::Error;
    };
    let Some(start_ticks) = fields
        .split_whitespace()
        .nth(19)
        .and_then(|value| value.parse::<u64>().ok())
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
        Live, MemberReading, SystemProcessIdentityHost, every_member, exit_code_and_stdout,
        ps_probe_output,
    };
    use larch_core::{
        IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
        ProcessErrorKind, ProcessIdentityHost as _, ProcessOutput, ProcessStatus,
    };
    use std::{
        cell::Cell,
        collections::{BTreeMap, BTreeSet},
        time::Duration,
    };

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

    #[test]
    fn a_process_table_marks_the_exited_and_refuses_what_it_cannot_read() {
        let session = |pid: i32| match pid {
            7 => Err(nix::errno::Errno::ESRCH),
            8 => Err(nix::errno::Errno::EPERM),
            _ => Ok(5),
        };
        let row = |pid, sid| larch_core::ProcessRow {
            pid,
            ppid: 5,
            pgid: pid,
            sid,
        };
        assert_eq!(
            super::parse_process_table("  6  5  6 Ss\n 9 5 9 Z+\n 7 5 7 S\n", session),
            Some(vec![row(6, Some(5)), row(9, None), row(7, None)])
        );
        assert_eq!(
            super::parse_process_table("6 5 6 Zl\n", session),
            Some(vec![row(6, Some(5))])
        );
        for unreadable in ["", "6 5 6 S\n8 5 8 S\n", "6 5 6\n", "6 x 6 S\n"] {
            assert_eq!(super::parse_process_table(unreadable, session), None);
        }
    }

    /// What one pass finds: each process that is listed, and what it is once it
    /// is read.
    type Pass<'a> = &'a [(i32, MemberReading)];

    fn row(pid: i32) -> MemberReading {
        MemberReading::Member(larch_core::ProcessRow {
            pid,
            ppid: 1,
            pgid: 9,
            sid: Some(9),
        })
    }

    /// A made-up kernel that gives `passes` one after the other and then the last
    /// one again and again, for `lists` lists: the members, and how many lists
    /// were asked for.
    fn members(passes: &[Pass<'_>], lists: usize) -> (Vec<i32>, bool, usize) {
        let given = Cell::new(0);
        let pass = |number: usize| passes[number.min(passes.len()) - 1];
        let list = || {
            given.set(given.get() + 1);
            (given.get() <= lists).then(|| pass(given.get()).iter().map(|one| one.0).collect())
        };
        let read = |pid| {
            let mut listed = pass(given.get()).iter();
            listed.find(|one| one.0 == pid).map(|one| one.1)
        };
        let found = every_member(list, read, &|| true);
        let pids = found.rows.iter().map(|row| row.pid).collect();
        (pids, found.whole, given.get())
    }

    const OTHERS: MemberReading = MemberReading::Other(1, 1, None);
    const OTHER: (i32, MemberReading) = (1, OTHERS);
    const GONE: MemberReading = MemberReading::Unsettled;

    #[test]
    fn nobody_is_left_out_of_the_members() {
        let ended = |start| MemberReading::Ended((start, 0));
        assert_eq!(members(&[&[OTHER]], 99), (vec![], true, 3));
        assert_eq!(members(&[&[OTHER, (10, row(10))]], 99), (vec![10], true, 3));
        // Each of a chain has started the next one and ended when it is read,
        // until one is met alive.
        let last: Pass<'_> = &[OTHER, (23, row(23))];
        assert_eq!(
            members(&[&[OTHER, (21, GONE)], &[OTHER, (22, GONE)], last], 99),
            (vec![23], true, 5)
        );
        // The same with those that nobody reaps. A list that Linux made as the
        // numbers started again misses the next one.
        let unreaped = (21, ended(5));
        let missed: Pass<'_> = &[OTHER, unreaped];
        let next: Pass<'_> = &[OTHER, unreaped, (2, row(2))];
        assert_eq!(members(&[missed, missed, next], 99), (vec![2], true, 5));
        assert_eq!(members(&[missed], 99), (vec![], true, 3));
        // A number that was another process's, alive or ended, goes to one of the
        // chain, which ends before it is read (#10202).
        for old in [OTHERS, ended(5)] {
            for new in [GONE, ended(6)] {
                let passes: [Pass<'_>; 4] = [
                    &[OTHER, (7, old)],
                    &[OTHER, (7, old)],
                    &[OTHER, (7, new)],
                    last,
                ];
                assert_eq!(members(&passes, 99), (vec![23], true, 6));
            }
        }
        // It goes to a session of its own before it is read, as the process that
        // had its number before was the leader of one.
        let leader = |start| MemberReading::Other(7, 7, Some((start, 0)));
        let passes: [Pass<'_>; 4] = [
            &[OTHER, (7, leader(5))],
            &[OTHER, (7, leader(5))],
            &[OTHER, (7, leader(6))],
            last,
        ];
        assert_eq!(members(&passes, 99), (vec![23], true, 6));
    }

    #[test]
    fn a_group_is_told_by_a_member_by_its_empty_session_or_by_the_kernel() {
        let member = |pgid, sid| larch_core::ProcessRow {
            pid: 7,
            ppid: 1,
            pgid,
            sid: Some(sid),
        };
        let homes = BTreeMap::from([(5, 3)]);
        let told = |group, rows: &[_], is_empty| {
            super::group_is_told(group, &homes, rows, |asked| {
                assert_eq!(asked, group);
                is_empty
            })
        };
        assert!(told(5, &[member(5, 3)], false));
        assert!(told(5, &[member(6, 4)], false));
        // Somebody else in its session may take turns with a member of it.
        assert!(!told(5, &[member(6, 3)], false));
        assert!(told(5, &[member(6, 3)], true));
        // Nobody told its session.
        assert!(!told(6, &[], false));
        assert!(told(6, &[], true));
    }

    /// Other processes that start and end all the time delay an answer only while
    /// no three passes in a row are free of them.
    #[test]
    fn others_that_come_and_go_do_not_keep_the_members_from_an_answer() {
        let calm: Pass<'_> = &[OTHER, (10, row(10))];
        let busy: Pass<'_> = &[OTHER, (10, row(10)), (30, GONE)];
        let passes: Vec<Pass<'_>> = (0..100)
            .map(|pass| if pass % 4 == 0 { busy } else { calm })
            .collect();
        assert_eq!(members(&passes, 99), (vec![10], true, 4));
        let passes: Vec<Pass<'_>> = (0..100)
            .map(|pass| {
                if pass % 2 == 0 && pass < 50 {
                    busy
                } else {
                    calm
                }
            })
            .collect();
        assert_eq!(members(&passes, 99), (vec![10], true, 52));
        // Without an end to it, whoever was found is named, and nothing proven.
        assert_eq!(members(&[busy], 40), (vec![10], false, 41));
    }

    #[test]
    fn an_unsure_reading_of_the_members_proves_nothing() {
        let given =
            |list: Option<Vec<i32>>, reading| every_member(|| list.clone(), |_| reading, &|| true);
        assert!(!given(None, Some(OTHERS)).whole);
        assert!(!given(Some(vec![1]), None).whole);
        // The time ends: three passes ask for it three times each.
        for (asked, whole) in [(0, false), (1, false), (4, false), (8, false), (9, true)] {
            let left = Cell::new(asked);
            let in_time = || left.replace(left.get() - 1) > 0;
            let found = every_member(|| Some(vec![10]), |pid| Some(row(pid)), &in_time);
            assert_eq!(found.whole, whole, "{asked}");
            assert_eq!(found.rows.len(), usize::from(asked > 3), "{asked}");
        }
    }

    #[test]
    fn a_stat_file_tells_who_is_alive() {
        let stat = |state: &str, threads: u32| {
            super::live_in_stat(&format!(
                "7 (a) b) {state} 5 7 7 0 -1 4 1 1 1 1 1 1 1 1 20 0 {threads} 0 99 1"
            ))
        };
        let live = Some(Ok(Live {
            parent: 5,
            started: (99, 0),
        }));
        assert_eq!(stat("S", 1), live);
        let ended = Some(Err(MemberReading::Ended((99, 0))));
        assert_eq!(stat("Z", 1), ended);
        assert_eq!(stat("X", 0), ended);
        // Its first thread has ended and another one runs on.
        assert_eq!(stat("Z", 2), live);
        assert_eq!(super::live_in_stat("7 (a) S 5"), None);
        assert_eq!(super::live_in_stat("nothing"), None);
    }

    /// The kernel's own answer, for the test itself and for ended processes.
    #[test]
    fn the_kernel_names_the_members_of_a_session_and_of_a_group() {
        let host = SystemProcessIdentityHost::new();
        let own = i32::try_from(std::process::id()).expect("pid");
        let place = |id: nix::Result<nix::unistd::Pid>| id.expect("own place").as_raw();
        let (pgid, sid) = (
            place(nix::unistd::getpgid(None)),
            place(nix::unistd::getsid(None)),
        );
        let row = larch_core::ProcessRow {
            pid: own,
            ppid: nix::unistd::getppid().as_raw(),
            pgid,
            sid: Some(sid),
        };
        let one = |number| BTreeSet::from([number]);
        let none = BTreeSet::new();
        // Under load one reading may run out of its time.
        let named = |sessions: &BTreeSet<i32>, groups: &BTreeSet<i32>| {
            (0..100)
                .map(|_| host.members_checked(sessions, groups))
                .find(|members| members.whole)
                .expect("members")
                .rows
        };
        let session = named(&one(sid), &none);
        assert!(session.contains(&row), "{session:?}");
        assert!(session.iter().all(|row| row.sid == Some(sid)));
        let group = named(&none, &one(pgid));
        assert!(group.contains(&row), "{group:?}");
        assert!(group.iter().all(|row| row.pgid == pgid));
        // Two processes of a session can take turns in a group, so only the kernel's
        // one answer proves that it is empty.
        assert_eq!(named(&one(i32::MAX), &one(i32::MAX)), []);
        assert_eq!(super::session_of_group(pgid), Some(sid));
        assert_eq!(super::session_of_group(i32::MAX), None);
        assert!(!super::group_is_empty(pgid) && super::group_is_empty(i32::MAX));
        assert!(!super::group_is_empty(1) && !super::group_is_empty(0));
        assert_eq!(host.bound_probes(Some(Duration::ZERO)), None);
        assert!(!host.members_checked(&one(sid), &none).whole);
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
