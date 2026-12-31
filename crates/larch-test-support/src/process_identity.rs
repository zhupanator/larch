use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicI32, Ordering},
    },
    time::Duration,
};

use larch_core::{
    IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
    ProcessIdentityHost, RecordedProcessIdentity, RegistryEntry, TerminateSignal, epoch_now,
    result_env_path,
};

const START_TIME: &str = "Fri Jul 3 17:01:02 2026";
const CURRENT_PID: i32 = 1;

/// The daemon's PID in [`fake_registry_entry`].
pub const FAKE_DAEMON_PID: i32 = 11;
/// The child's PID in [`fake_registry_entry`].
pub const FAKE_CHILD_PID: i32 = 12;

/// The number of the next [`FakeProcesses::start`]. No other table has it, so
/// that a row registered for one is never taken for another's.
static NEXT_PID: AtomicI32 = AtomicI32::new(1_000_000_001);

/// How one process in a [`FakeProcessHost`] answers a probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FakeProcess {
    /// It runs and matches [`FakeProcessHost::identity`].
    Live,
    /// It runs, but its `ps` probe times out.
    Unanswered,
    /// Its PID now belongs to a process with another birth identity.
    Recycled,
    /// [`Self::Recycled`], but only its first `ps` probe is answered.
    RecycledOnce,
}

/// What a process that [`FakeProcesses::start`] starts does at a TERM. A KILL
/// ends each.
pub enum OnTerm {
    /// It ends.
    Ends,
    /// It runs on.
    Ignored,
    /// It does this last, then ends.
    EndsAfter(Box<dyn FnOnce() + Send>),
}

/// A signal to the process group `pgid`, sent `at` this time of its sender.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FakeSignal {
    pub pgid: i32,
    pub signal: TerminateSignal,
    pub at: Duration,
}

struct Process {
    kind: FakeProcess,
    session: i32,
    directory: Option<PathBuf>,
    on_term: OnTerm,
}

#[derive(Default)]
struct Table {
    processes: BTreeMap<i32, Process>,
    ended: BTreeSet<i32>,
    answered: BTreeSet<i32>,
    signals: Vec<FakeSignal>,
    waited: Duration,
    at_next_probe: Option<Box<dyn FnOnce() + Send>>,
}

/// An in-memory process table for the [`FakeProcessHost`]s of several threads.
///
/// Each process leads a group of its own. A PID that no process of it ever had
/// fails the test: nothing is known of it.
pub struct FakeProcesses(Mutex<Table>);

impl Default for FakeProcesses {
    /// Hold the live current process alone.
    fn default() -> Self {
        Self::holding(&[], &[])
    }
}

impl FakeProcesses {
    /// Hold `processes`, in the session of [`FAKE_DAEMON_PID`], and the live
    /// current process. Those of the PIDs `ended` that `processes` lacks ran
    /// once.
    fn holding(processes: &[(i32, FakeProcess)], ended: &[i32]) -> Self {
        let process = |(pid, kind): (i32, FakeProcess)| {
            let session = match kind {
                _ if pid == CURRENT_PID => CURRENT_PID,
                // It came after the job, so it is in no session of the job's.
                FakeProcess::Recycled | FakeProcess::RecycledOnce => 1,
                FakeProcess::Live | FakeProcess::Unanswered => FAKE_DAEMON_PID,
            };
            let process = Process {
                kind,
                session,
                directory: None,
                on_term: OnTerm::Ends,
            };
            (pid, process)
        };
        let current = (CURRENT_PID, FakeProcess::Live);
        Self(Mutex::new(Table {
            processes: processes
                .iter()
                .copied()
                .chain([current])
                .map(process)
                .collect(),
            ended: ended.iter().copied().collect(),
            ..Table::default()
        }))
    }

    /// Hold the live daemon and child of a [`fake_registry_entry`].
    #[must_use]
    pub fn holding_job() -> Self {
        Self::holding(
            &[
                (FAKE_DAEMON_PID, FakeProcess::Live),
                (FAKE_CHILD_PID, FakeProcess::Live),
            ],
            &[],
        )
    }

    /// A panic elsewhere while the table was held has failed the test already.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start a process that works in `directory`, in the session of the current
    /// one: its PID, which [`FakeProcessHost::identity`] identifies.
    #[must_use]
    pub fn start(&self, directory: &Path, on_term: OnTerm) -> i32 {
        let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
        let process = Process {
            kind: FakeProcess::Live,
            session: CURRENT_PID,
            directory: Some(directory.to_owned()),
            on_term,
        };
        self.table().processes.insert(pid, process);
        pid
    }

    /// The process `pid` ends, if it runs.
    pub fn end(&self, pid: i32) {
        self.table().end(pid);
    }

    /// Where the processes of [`Self::start`] that run work.
    #[must_use]
    pub fn directories(&self) -> Vec<PathBuf> {
        self.table()
            .processes
            .values()
            .filter_map(|process| process.directory.clone())
            .collect()
    }

    /// Every group signal sent, in order.
    #[must_use]
    pub fn signals(&self) -> Vec<FakeSignal> {
        self.table().signals.clone()
    }

    /// Do `this` once, when a process is next asked for with `ps`.
    pub fn at_next_probe(&self, this: impl FnOnce() + Send + 'static) {
        self.table().at_next_probe = Some(Box::new(this));
    }

    /// How long its hosts paused, all together.
    #[must_use]
    pub fn waited(&self) -> Duration {
        self.table().waited
    }

    fn kind(&self, pid: i32) -> Option<FakeProcess> {
        let table = self.table();
        let kind = table.processes.get(&pid).map(|process| process.kind);
        let known = kind.is_some() || table.ended.contains(&pid);
        drop(table);
        assert!(known, "the fake process table never held {pid}");
        kind
    }
}

impl Table {
    fn end(&mut self, pid: i32) -> bool {
        self.ended.insert(pid);
        self.processes.remove(&pid).is_some()
    }
}

/// A host whose processes are those of a [`FakeProcesses`], and whose clock and
/// probe limits are its own. It moves its clock by its pauses.
pub struct FakeProcessHost {
    processes: Arc<FakeProcesses>,
    now: Cell<Duration>,
    probe_takes: Cell<Duration>,
    failing: Cell<u32>,
    probes_until: Cell<Option<Duration>>,
}

impl FakeProcessHost {
    /// Look at `processes` and the live current process alone. A signal ends
    /// each. The two that a [`fake_registry_entry`] names have ended when
    /// `processes` lacks them.
    #[must_use]
    pub fn new(processes: &[(i32, FakeProcess)]) -> Self {
        let ended = [FAKE_DAEMON_PID, FAKE_CHILD_PID];
        Self::on(Arc::new(FakeProcesses::holding(processes, &ended)))
    }

    /// Look at `processes`.
    #[must_use]
    pub fn on(processes: Arc<FakeProcesses>) -> Self {
        Self {
            processes,
            now: Cell::default(),
            probe_takes: Cell::default(),
            failing: Cell::default(),
            probes_until: Cell::default(),
        }
    }

    /// Have each `ps` probe take `duration`.
    pub fn slow_probes(&self, duration: Duration) {
        self.probe_takes.set(duration);
    }

    /// Have the next `count` `ps` probes of one process time out.
    pub fn fail_probes(&self, count: u32) {
        self.failing.set(count);
    }

    /// The identity recorded for `pid` while it ran.
    #[must_use]
    pub fn identity(pid: i32) -> RecordedProcessIdentity {
        RecordedProcessIdentity {
            pid,
            pgid: pid,
            start_time: START_TIME.to_owned(),
            birth_identity: Some(birth_identity(pid, 1)),
            command_signature: "worker".to_owned(),
            expected_signature: String::new(),
        }
    }

    /// Every group signal sent, in order.
    #[must_use]
    pub fn signals(&self) -> Vec<(i32, TerminateSignal)> {
        let signals = self.processes.signals().into_iter();
        signals.map(|sent| (sent.pgid, sent.signal)).collect()
    }

    fn process(&self, pid: i32) -> Option<FakeProcess> {
        self.processes.kind(pid)
    }
}

/// The registry row of an unfinished job of `step` under `tmpdir`, whose
/// daemon and child are [`FAKE_DAEMON_PID`] and [`FAKE_CHILD_PID`].
///
/// # Panics
///
/// Panics when the job's directory cannot be created or named.
#[must_use]
pub fn fake_registry_entry(tmpdir: &Path, run_id: &str, step: &str) -> RegistryEntry {
    let tmpdir = fs::canonicalize(tmpdir).expect("job tmpdir");
    let log_dir = tmpdir.join("bgjob");
    fs::create_dir_all(&log_dir).expect("bgjob directory");
    let now = epoch_now();
    RegistryEntry {
        step: step.to_owned(),
        run_id: run_id.to_owned(),
        result_env: result_env_path(&tmpdir, step).expect("result path"),
        stdout_log: log_dir.join(format!("{step}.stdout.log")),
        stderr_log: log_dir.join(format!("{step}.stderr.log")),
        tmpdir,
        log_dir,
        clone_path: env::current_dir().expect("current directory"),
        daemon: FakeProcessHost::identity(FAKE_DAEMON_PID),
        child: FakeProcessHost::identity(FAKE_CHILD_PID),
        child_allows_exec: false,
        owner: None,
        start_epoch: now,
        heartbeat_epoch: now,
        budget_s: 60,
        teardown_grace_ms: None,
        recovery_inputs_recorded: true,
        merge_result_env: None,
        terminal_stdout_key: None,
        sentinel_paths: Vec::new(),
    }
}

/// The birth of the `birth`th process that had the number `pid`.
fn birth_identity(pid: i32, birth: u64) -> ProcessBirthIdentity {
    let pid = u64::try_from(pid).expect("a PID");
    ProcessBirthIdentity::Darwin {
        seconds: birth * 10_000 + pid / 1_000_000,
        microseconds: pid % 1_000_000,
    }
}

/// larch asks for something that the fake does not have: no answer is right.
fn unmodelled(what: &str) -> ! {
    panic!("the fake process host does not model {what}")
}

impl ProcessIdentityHost for FakeProcessHost {
    fn get_pgid(&self, pid: i32) -> Option<i32> {
        self.process(pid).map(|_| pid)
    }

    fn process_is_zombie(&self, pid: i32) -> bool {
        let _known = self.process(pid);
        false
    }

    fn probe_ps_identity(&self, pid: i32) -> IdentityProbeOutput {
        let process = self.process(pid);
        let first = self.processes.table().at_next_probe.take();
        if let Some(first) = first {
            first();
        }
        if let Some(left) = self.failing.get().checked_sub(1) {
            self.failing.set(left);
            return IdentityProbeOutput::Timeout;
        }
        let end = self.now.get() + self.probe_takes.get();
        let until = self.probes_until.get().unwrap_or(Duration::MAX);
        self.now.set(end.min(until.max(self.now.get())));
        if end > until {
            return IdentityProbeOutput::Timeout;
        }
        match process {
            None => IdentityProbeOutput::Missing,
            Some(FakeProcess::Unanswered) => IdentityProbeOutput::Timeout,
            Some(FakeProcess::RecycledOnce) if !self.processes.table().answered.insert(pid) => {
                IdentityProbeOutput::Timeout
            }
            Some(FakeProcess::Live | FakeProcess::Recycled | FakeProcess::RecycledOnce) => {
                IdentityProbeOutput::Stdout(format!("{START_TIME} worker"))
            }
        }
    }

    fn probe_process_birth_identity(&self, pid: i32) -> ProcessBirthIdentityProbeOutput {
        match self.process(pid) {
            None => ProcessBirthIdentityProbeOutput::Missing,
            Some(FakeProcess::Recycled | FakeProcess::RecycledOnce) => {
                ProcessBirthIdentityProbeOutput::Identity(birth_identity(pid, 2))
            }
            Some(FakeProcess::Live | FakeProcess::Unanswered) => {
                ProcessBirthIdentityProbeOutput::Identity(birth_identity(pid, 1))
            }
        }
    }

    /// No process has a child: each of [`Self::process_table`] has the parent 1.
    fn pgrep_children(&self, pid: i32) -> Vec<i32> {
        let _known = self.process(pid);
        Vec::new()
    }

    fn pgrep_group(&self, pgid: i32) -> Vec<i32> {
        self.process(pgid).map(|_| pgid).into_iter().collect()
    }

    fn process_table(&self) -> Option<Vec<larch_core::ProcessRow>> {
        let row = |(pid, process): (&i32, &Process)| larch_core::ProcessRow {
            pid: *pid,
            ppid: 1,
            pgid: *pid,
            sid: process.session,
            started: match process.kind {
                FakeProcess::Live | FakeProcess::Unanswered => 1,
                FakeProcess::Recycled | FakeProcess::RecycledOnce => 2,
            },
        };
        Some(self.processes.table().processes.iter().map(row).collect())
    }

    fn signal_process(&self, pid: i32, _signal: TerminateSignal) -> bool {
        unmodelled(&format!("a signal to the process {pid} alone"))
    }

    fn signal_group(&self, pgid: i32, signal: TerminateSignal) -> bool {
        let _known = self.process(pgid);
        let mut table = self.processes.table();
        table.signals.push(FakeSignal {
            pgid,
            signal,
            at: self.now.get(),
        });
        let Some(process) = table.processes.get_mut(&pgid) else {
            return false;
        };
        if signal == TerminateSignal::Term {
            match std::mem::replace(&mut process.on_term, OnTerm::Ignored) {
                OnTerm::Ignored => return true,
                OnTerm::Ends => {}
                OnTerm::EndsAfter(last) => {
                    // It may take a while, in which others look at the table.
                    drop(table);
                    last();
                    table = self.processes.table();
                }
            }
        }
        table.end(pgid);
        true
    }

    fn sleep(&self, duration: Duration) {
        self.now.set(self.now.get() + duration);
        self.processes.table().waited += duration;
    }

    fn monotonic_now(&self) -> Duration {
        self.now.get()
    }

    fn wall_time_secs(&self) -> f64 {
        self.now.get().as_secs_f64()
    }

    fn bound_probes(&self, until: Option<Duration>) -> Option<Duration> {
        self.probes_until.replace(until)
    }

    fn current_pid(&self) -> i32 {
        CURRENT_PID
    }

    fn parent_pid(&self) -> i32 {
        unmodelled("the parent of the current process")
    }

    fn parent_of(&self, pid: i32) -> Option<i32> {
        unmodelled(&format!("the parent of {pid}"))
    }

    fn list_processes(&self) -> Option<Vec<(i32, String)>> {
        unmodelled("the commands of all processes")
    }

    fn resolve_path(&self, path: &str) -> String {
        unmodelled(&format!("resolving {path}"))
    }

    fn append_kill_log_line(&self, path: &Path, line: &str) {
        let log = fs::OpenOptions::new().create(true).append(true).open(path);
        log.and_then(|mut log| log.write_all(line.as_bytes()))
            .expect("kill log");
    }

    fn write_identity_file(&self, path: &Path, _text: &str) -> Result<(), String> {
        unmodelled(&format!("writing {}", path.display()))
    }

    fn read_identity_file(&self, path: &Path) -> Option<String> {
        unmodelled(&format!("reading {}", path.display()))
    }

    fn remove_file(&self, path: &Path) {
        unmodelled(&format!("removing {}", path.display()))
    }

    fn is_regular_file(&self, path: &Path) -> bool {
        unmodelled(&format!("looking at {}", path.display()))
    }

    fn file_mtime_ns(&self, path: &Path) -> Option<u64> {
        unmodelled(&format!("the time of {}", path.display()))
    }

    fn read_text_lossy(&self, path: &Path) -> Option<String> {
        unmodelled(&format!("reading {}", path.display()))
    }
}
