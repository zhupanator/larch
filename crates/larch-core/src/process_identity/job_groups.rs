//! Every process group of one background job, stopped and proven gone (#9775).
//!
//! A job's worker leads one process group, but a command it runs can start its
//! own: a reviewer's CLI does. The daemon's supervisor calls `setsid`, so the
//! daemon, the worker and everything below them share one session, whose id is
//! the daemon's process group. No other process can join that session, and its
//! id is not handed out again while it has a member. While a recorded process
//! of the job is still in it, the session therefore names the job's groups even
//! once the wrapper that started them is gone. A descendant that left the
//! session is found through its parent while that parent lives. That nobody is
//! left is never concluded from `ps` alone, which can miss a group that has a
//! member all the time (#10202).
//!
//! What a stop learns is stored before it signals ([`StopEvidence`]), so a
//! later stop can finish one that was cut short. A look whose finds cannot be
//! stored has failed, and nothing is signaled after a failed look.

use super::stop_evidence::{StopEvidence, StopRecord};
use super::{
    ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity, SignalRequest,
    TERMINATE_CONFIRM_TIMEOUT, TerminateSignal, TerminationResult, ValidationResult,
    collect_descendants, confirm_process_group_absent_by, confirmation_deadline, patience,
    read_process_identity, signal_group_and_descendants, signal_group_from_anchor,
    validate_process_identity_with_policy,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

/// Delay between two looks at a job's process groups.
const JOB_GROUPS_POLL: Duration = Duration::from_millis(100);
/// Looks for a group started while the KILLs were sent.
const KILL_ROUNDS: usize = 3;
/// Looks in a row that find no group a signal may go to before a stop gives
/// up: one alone may have met a process that was just starting or ending.
const UNVERIFIED_LOOKS: usize = 3;
/// Why a stop its caller's time limit cut short is not over.
pub const STOP_TIME_LIMIT: &str = "stop-time-limit";
/// Why a look failed: the process table could not be read.
const TABLE_UNREADABLE: &str = "process-table-probe-error";
/// Why a stop failed whose evidence has no place: its registry may be gone.
pub const EVIDENCE_NOT_STORED: &str = "stop-evidence-not-stored";

/// Whether to look once more though the time is over: one `ps` that hangs can
/// use up all of it alone (#10198). `had` says that this was granted before.
fn one_more_look(reason: &str, had: &mut bool) -> bool {
    reason == TABLE_UNREADABLE && !std::mem::replace(had, true)
}

/// One process, as one `ps` answer and the kernel's session id give it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessRow {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    /// `None` when it had ended by the time its session was asked for. It then
    /// still ties the processes that it started, and its group, to its parent.
    pub sid: Option<i32>,
}

impl ProcessRow {
    /// Whether it is alive in one of `sessions` or `groups`.
    #[must_use]
    pub fn is_member(&self, sessions: &BTreeSet<i32>, groups: &BTreeSet<i32>) -> bool {
        self.sid
            .is_some_and(|sid| sessions.contains(&sid) || groups.contains(&self.pgid))
    }
}

/// Processes that were looked for.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Members {
    pub rows: Vec<ProcessRow>,
    /// Whether nobody can be missing. Only then do they prove an absence.
    pub whole: bool,
}

/// A group of the job and the members that tie it to the job.
struct JobGroup {
    pgid: i32,
    /// The session the group belongs to. A group never changes session, so
    /// the same number in another session is another, later group.
    sid: i32,
    /// Empty while the group is known but no member's identity could be
    /// bound to the job: it is then reported and never signaled.
    anchors: Vec<RecordedProcessIdentity>,
    killed: bool,
}

/// A group of the job that still has a member.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LiveGroup {
    pgid: i32,
    /// Whether a recorded member still proves the group is the job's.
    verified: bool,
}

/// How to stop a job: its overall grace, its kill log and who asks.
pub struct JobStopRequest<'a> {
    pub log_path: Option<&'a Path>,
    pub caller: &'a str,
    pub reason: &'a str,
    /// The time from the first TERM to the KILL of whatever is left, once for
    /// the whole job, an earlier stop's TERM included.
    pub grace: Duration,
    /// When the caller's time ends, on the host's monotonic clock. Nothing is
    /// signaled past it: the stop returns [`STOP_TIME_LIMIT`], for a later one
    /// to go on. The caller bounds the host's probes by the same time
    /// ([`ProcessIdentityHost::bound_probes`]).
    pub until: Option<Duration>,
}

impl JobStopRequest<'_> {
    /// Refuse to go on past the caller's time.
    fn in_time(&self, host: &dyn ProcessIdentityHost) -> Result<(), String> {
        if self
            .until
            .is_some_and(|until| host.monotonic_now() >= until)
        {
            return Err(STOP_TIME_LIMIT.to_owned());
        }
        Ok(())
    }
}

/// The process groups of one job, from its recorded worker and daemon and
/// from what earlier stops of it stored.
pub struct JobGroups<'a> {
    worker: &'a RecordedProcessIdentity,
    policy: ProcessIdentityValidationPolicy,
    daemon: &'a RecordedProcessIdentity,
    evidence: StopEvidence,
    /// Whether the stored evidence could not be read, so nothing is proven.
    unreadable: bool,
    groups: Vec<JobGroup>,
    /// What the looks learned and could not store yet.
    unsaved: Vec<StopRecord>,
    /// The groups whose coming TERM is stored, by number.
    asking: BTreeSet<i32>,
    /// The groups that had their TERM, by number.
    asked: BTreeSet<i32>,
    /// The wall clock of the first TERM a stop of the job sent, in
    /// milliseconds.
    earlier_term_ms: Option<u64>,
    /// When the one grace ends, once it runs.
    deadline: Option<Duration>,
    survivor: Option<i32>,
}

impl<'a> JobGroups<'a> {
    /// The groups of the job, whose stops store what they learn at
    /// `evidence_path`.
    #[must_use]
    pub fn new(
        worker: &'a RecordedProcessIdentity,
        policy: ProcessIdentityValidationPolicy,
        daemon: &'a RecordedProcessIdentity,
        evidence_path: PathBuf,
    ) -> Self {
        let evidence = StopEvidence::new(evidence_path, daemon);
        let stored = evidence.load();
        let mut job = Self {
            worker,
            policy,
            daemon,
            evidence,
            unreadable: stored.is_err(),
            groups: Vec::new(),
            unsaved: Vec::new(),
            asking: BTreeSet::new(),
            asked: BTreeSet::new(),
            earlier_term_ms: None,
            deadline: None,
            survivor: None,
        };
        for record in stored.unwrap_or_default() {
            match record {
                StopRecord::Asking { pgid } => {
                    job.asking.insert(pgid);
                }
                StopRecord::Term { pgid, at_ms } => {
                    job.asked.insert(pgid);
                    job.earlier_term_ms =
                        Some(job.earlier_term_ms.map_or(at_ms, |first| first.min(at_ms)));
                }
                StopRecord::Member {
                    pgid,
                    sid,
                    identity,
                } => job.keep(pgid, sid, identity),
            }
        }
        job
    }

    /// A group the last look found alive, for the operator.
    #[must_use]
    pub const fn survivor(&self) -> Option<i32> {
        self.survivor
    }

    /// Whether any group of the job may still have a member. A failed look
    /// counts as yes.
    pub fn may_survive(&mut self, host: &dyn ProcessIdentityHost) -> bool {
        self.unreadable || self.look(host).map_or(true, |live| !live.is_empty())
    }

    /// Whether a recorded member proves that a group still alive is the job's,
    /// also once its worker is gone. A failed look proves nothing.
    pub fn has_verified_survivor(&mut self, host: &dyn ProcessIdentityHost) -> bool {
        !self.unreadable
            && self
                .look(host)
                .is_ok_and(|live| live.iter().any(|group| group.verified))
    }

    /// Ask the job to stop, give all of it one grace, and kill what is left.
    ///
    /// The worker's group is asked first and alone, so a landing can clean up
    /// with its own forge calls and a reviewer's wrapper can end its CLI. A
    /// group that outlives the worker's is asked next, within the same grace,
    /// which starts at the first TERM. A stop that an earlier one began asks
    /// no group twice and has what is left of that one's grace. It returns as
    /// soon as nothing is left, or nothing that may be signaled. `tick` runs
    /// at each look.
    ///
    /// It proves nothing about the end: only [`Self::confirm_absent`] does.
    ///
    /// # Errors
    ///
    /// The reason a worker that may be there cannot be signaled safely, or
    /// [`STOP_TIME_LIMIT`].
    pub fn stop(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        tick: &mut dyn FnMut(),
    ) -> Result<(), String> {
        if self.unreadable {
            return Err("stop-evidence-unreadable".to_owned());
        }
        let started = host.monotonic_now();
        // Look before the TERM: a wrapper that dies of it takes with it the
        // only link to a child that left the session.
        let mut had_one_more = false;
        let mut look = loop {
            request.in_time(host)?;
            match self.look(host) {
                Err(reason)
                    if host.monotonic_now()
                        >= started.saturating_add(TERMINATE_CONFIRM_TIMEOUT) =>
                {
                    if !one_more_look(&reason, &mut had_one_more) {
                        return Err(reason);
                    }
                }
                Err(_) => host.sleep(JOB_GROUPS_POLL),
                live => break live,
            }
        };
        request.in_time(host)?;
        self.deadline = self.earlier_term_ms.map(|first| {
            let spent = Duration::from_millis(wall_ms(host).saturating_sub(first));
            host.monotonic_now()
                .saturating_add(request.grace.saturating_sub(spent))
        });
        let mut worker = validate_process_identity_with_policy(host, self.worker, self.policy);
        if worker.ok && !self.asked.contains(&self.worker.pgid) {
            worker = self.ask_worker(host, request)?;
            if worker.ok && !self.asked.contains(&self.worker.pgid) {
                // The TERM was not delivered: the next look may ask again.
                host.sleep(JOB_GROUPS_POLL);
                look = self.look(host);
            }
        }
        if !worker.ok && !worker.proves_gone(self.worker) {
            return Err(worker.reason);
        }
        let asking = host.monotonic_now();
        let mut unverified = 0;
        had_one_more = false;
        loop {
            tick();
            if let Ok(live) = &look {
                if live.is_empty() {
                    return Ok(());
                }
                if live.iter().any(|group| group.verified) {
                    unverified = 0;
                } else {
                    unverified += 1;
                    if unverified == UNVERIFIED_LOOKS {
                        return Ok(());
                    }
                }
                let first = live
                    .iter()
                    .map(|group| group.pgid)
                    .find(|pgid| *pgid == self.worker.pgid);
                if let Err(reason) =
                    self.signal_groups(host, request, TerminateSignal::Term, live, first)
                {
                    look = Err(reason);
                }
            }
            request.in_time(host)?;
            let now = host.monotonic_now();
            let deadline = self
                .deadline
                .unwrap_or_else(|| asking.saturating_add(request.grace));
            if now >= deadline {
                match look {
                    Ok(_) => break,
                    // What the KILL would leave behind is not known.
                    Err(reason) if now >= deadline.saturating_add(TERMINATE_CONFIRM_TIMEOUT) => {
                        if !one_more_look(&reason, &mut had_one_more) {
                            return Err(reason);
                        }
                        look = self.look(host);
                        continue;
                    }
                    Err(_) => {}
                }
            }
            host.sleep(JOB_GROUPS_POLL);
            look = self.look(host);
        }
        if self.deadline.is_none() {
            // No group could be asked, so none has had its time.
            return Err("no-group-signaled".to_owned());
        }
        for _ in 0..KILL_ROUNDS {
            let Ok(live) = &look else { break };
            if !self.signal_groups(host, request, TerminateSignal::Kill, live, None)? {
                break;
            }
            request.in_time(host)?;
            look = self.look(host);
        }
        Ok(())
    }

    /// Prove that no group of the job has a member left, within the usual
    /// confirmation time, or before `until` when that is sooner.
    ///
    /// A direct parent reaps the worker first. A failed look, a live group and
    /// a group whose owner cannot be told are each a reason, never absence.
    pub fn confirm_absent(
        &mut self,
        host: &dyn ProcessIdentityHost,
        until: Option<Duration>,
    ) -> TerminationResult {
        let deadline = confirmation_deadline(host, until);
        // Sooner than `deadline` only in a test that asks for it, and then only
        // once something was found alive.
        let found_deadline = host
            .monotonic_now()
            .saturating_add(patience(TERMINATE_CONFIRM_TIMEOUT))
            .min(deadline);
        let validation = validate_process_identity_with_policy(host, self.worker, self.policy);
        let mut result = if validation.reason != "missing-pid"
            && validation.proves_gone(self.worker)
        {
            // Another process has the worker's PID, so its number names
            // another group too.
            TerminationResult {
                terminated: true,
                reason: "terminated".to_owned(),
                validation,
            }
        } else {
            confirm_process_group_absent_by(host, self.worker, self.policy, Some(found_deadline))
        };
        if !result.terminated {
            self.survivor = Some(self.worker.pgid);
            return result;
        }
        if self.unreadable {
            result.terminated = false;
            "stop-evidence-unreadable".clone_into(&mut result.reason);
            return result;
        }
        // The last group found alive says more than a last look that failed.
        let mut found = None;
        let mut had_one_more = false;
        loop {
            let look = self.look(host);
            let failed = look.as_ref().err().cloned();
            let reason = match look {
                Err(reason) => found.clone().unwrap_or(reason),
                Ok(live) => match live.first() {
                    None => return result,
                    Some(group) if group.verified => {
                        format!("process-group-still-live:{}", group.pgid)
                    }
                    Some(group) => format!("process-group-unverified:{}", group.pgid),
                },
            };
            if reason.starts_with("process-group-") {
                found = Some(reason.clone());
            }
            let now = host.monotonic_now();
            if now >= deadline || (found.is_some() && now >= found_deadline) {
                if until.is_none_or(|until| now < until)
                    && failed.is_some_and(|failed| one_more_look(&failed, &mut had_one_more))
                {
                    continue;
                }
                result.terminated = false;
                result.reason = reason;
                return result;
            }
            host.sleep(JOB_GROUPS_POLL);
        }
    }

    /// Store, once, that the group `pgid` is about to have its TERM.
    fn store_asking(&mut self, pgid: i32) -> Result<(), String> {
        if self.asking.insert(pgid) && !self.evidence.store(&StopRecord::Asking { pgid }) {
            self.asking.remove(&pgid);
            return Err(EVIDENCE_NOT_STORED.to_owned());
        }
        Ok(())
    }

    /// Note a TERM that was just delivered. The first one starts the grace. One
    /// that cannot be stored is a later stop's to send again.
    fn note_term(&mut self, host: &dyn ProcessIdentityHost, pgid: i32, grace: Duration) {
        self.asked.insert(pgid);
        self.deadline
            .get_or_insert_with(|| host.monotonic_now().saturating_add(grace));
        let at_ms = wall_ms(host);
        self.earlier_term_ms.get_or_insert(at_ms);
        let _ = self.evidence.store(&StopRecord::Term { pgid, at_ms });
    }

    /// TERM to the worker's group, bound to the worker's own identity. One that
    /// was not delivered is not noted, so the group is still to be asked.
    fn ask_worker(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
    ) -> Result<ValidationResult, String> {
        let descendants = collect_descendants(host, self.worker.pid);
        request.in_time(host)?;
        self.store_asking(self.worker.pgid)?;
        let signaled = signal_group_and_descendants(
            host,
            &SignalRequest {
                log_path: request.log_path,
                recorded: self.worker,
                descendants: &descendants,
                command: &self.worker.command_signature,
                signal: TerminateSignal::Term,
                caller: request.caller,
                reason: request.reason,
                until: None,
            },
            self.policy,
        );
        if signaled.delivered {
            self.note_term(host, self.worker.pgid, request.grace);
        }
        Ok(signaled.validation)
    }

    /// Send `signal` to each group of `live` that has not had it, or to `only`
    /// that one, when a recorded member still proves the group is the job's. A
    /// TERM that was not delivered leaves its group to be asked at a later look.
    /// Whether any was sent.
    fn signal_groups(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        signal: TerminateSignal,
        live: &[LiveGroup],
        only: Option<i32>,
    ) -> Result<bool, String> {
        let mut sent = false;
        for index in 0..self.groups.len() {
            request.in_time(host)?;
            let group = &self.groups[index];
            let pgid = group.pgid;
            let had = match signal {
                TerminateSignal::Term => self.asked.contains(&pgid),
                TerminateSignal::Kill => group.killed,
            };
            if had
                || !live.iter().any(|live| live.pgid == pgid && live.verified)
                || only.is_some_and(|only| only != pgid)
            {
                continue;
            }
            if signal == TerminateSignal::Term {
                self.store_asking(pgid)?;
            }
            let Some(signaled) = signal_group_from_anchor(
                host,
                &self.groups[index].anchors,
                signal,
                request.log_path,
                request.caller,
                request.reason,
            ) else {
                continue;
            };
            sent = true;
            match signal {
                TerminateSignal::Term if signaled.delivered => {
                    self.note_term(host, pgid, request.grace);
                }
                TerminateSignal::Term => {}
                TerminateSignal::Kill => self.groups[index].killed = true,
            }
        }
        Ok(sent)
    }

    /// Take one look at the process table: learn the job's groups and give
    /// those with a member.
    ///
    /// # Errors
    ///
    /// The table cannot be read, or what was learned cannot be stored.
    fn look(&mut self, host: &dyn ProcessIdentityHost) -> Result<Vec<LiveGroup>, String> {
        let mut table = self.read(host, &[])?;
        let rows = &table.rows;
        if let Some(row) = rows.iter().find(|row| is_alive(host, self.worker, row))
            && let Some(sid) = row.sid
            && !self.is_recorded(host, row)
        {
            self.keep(row.pgid, sid, Some(self.worker.clone()));
        }
        let left = self.who_left(host, rows);
        let owned = self.owned(host, rows);
        let new: Vec<ProcessRow> = rows
            .iter()
            .filter(|row| owned.contains(&row.pid) && !self.is_recorded(host, row))
            .copied()
            .collect();
        if !new.is_empty() {
            match self.record(host, &new, &left) {
                Ok(newer) => table = newer,
                Err(reason) => {
                    self.know(&left);
                    // This may be the stop's last look, and a later stop has no
                    // other trace of a group whose leader and parent are gone by
                    // then.
                    let _ = self.save();
                    return Err(reason);
                }
            }
        }
        self.know(&left);
        let rows = &table.rows;
        let left = self.who_left(host, rows);
        self.know(&left);
        let mut live: Vec<LiveGroup> = self
            .groups
            .iter()
            .filter(|group| rows.iter().any(|row| group.holds(row)))
            .map(|group| LiveGroup {
                pgid: group.pgid,
                verified: group.is_verified(host, rows),
            })
            .collect();
        // Whoever else may be the job's is reported, and never signaled: a group
        // that started or changed since the first table, or one in a session of
        // which no recorded process is left.
        let possible = self.possible(host, rows);
        for row in rows {
            if row.sid.is_some()
                && possible.contains(&row.pid)
                && live.iter().all(|group| group.pgid != row.pgid)
            {
                live.push(LiveGroup {
                    pgid: row.pgid,
                    verified: false,
                });
            }
        }
        self.survivor = live.first().map(|group| group.pgid);
        self.save()?;
        if live.is_empty() && !table.whole {
            return Err(TABLE_UNREADABLE.to_owned());
        }
        Ok(live)
    }

    /// Whoever may be the job's in a session that isn't known yet. Their tie to
    /// the job may be gone at the next look.
    fn who_left(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> Vec<ProcessRow> {
        let sessions = self.sessions();
        let possible = self.possible(host, rows);
        rows.iter()
            .filter(|row| {
                row.sid.is_some_and(|sid| !sessions.contains(&sid))
                    && possible.contains(&row.pid)
                    && row.pgid != self.daemon.pgid
            })
            .copied()
            .collect()
    }

    /// Know the groups of `rows`, without a proof that they are the job's.
    fn know(&mut self, rows: &[ProcessRow]) {
        for row in rows {
            self.learn(row, None);
        }
    }

    /// Read the process table, with the living members of the job's sessions and
    /// of those of `new`.
    ///
    /// `ps` alone can miss a group that has a member all the time: one that it
    /// names may end before its session is asked for, and may have started the
    /// next one after `ps` looked (#10202).
    fn read(&self, host: &dyn ProcessIdentityHost, new: &[ProcessRow]) -> Result<Members, String> {
        let mut rows = host.process_table().ok_or(TABLE_UNREADABLE)?;
        let mut sessions = self.sessions();
        sessions.extend(new.iter().filter_map(|row| row.sid));
        // Nobody knows the session of one that has ended. Its group is asked for
        // when nobody else in the table tells the session. The daemon has yet to
        // reap the worker when that one has ended: its group is in the daemon's
        // session, like the supervisor's.
        let mut groups = ended_groups(&rows, &self.possible(host, &rows));
        groups.retain(|pgid| {
            *pgid != self.daemon.pgid
                && rows.iter().all(|row| {
                    row.pgid != *pgid
                        || row.sid.is_none()
                            && !(row.pid == self.worker.pid
                                && row.ppid == self.daemon.pid
                                && row.pgid == self.worker.pgid)
                })
        });
        let members = host.members_checked(&sessions, &groups);
        for member in members.rows {
            match rows.iter_mut().find(|row| row.pid == member.pid) {
                Some(row) => *row = member,
                None => rows.push(member),
            }
        }
        Ok(Members {
            rows,
            whole: members.whole,
        })
    }

    /// The job's session, and those that processes of it made for themselves.
    fn sessions(&self) -> BTreeSet<i32> {
        std::iter::once(self.daemon.pgid)
            .chain(self.groups.iter().map(|group| group.sid))
            .collect()
    }

    /// The PIDs in `rows` that may be the job's work. That authorizes no signal:
    /// only [`Self::owned`] is proof.
    ///
    /// They are those in a session of the job, a recorded process wherever it
    /// went, the descendants of these, and the group of one of these that ended
    /// while the table was read. A session's or a group's number may be a later
    /// one's by now. Work can also join the supervisor's group.
    fn possible(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let sessions = self.sessions();
        let own = self.supervisors_own(rows);
        let of_the_work = |row: &ProcessRow| {
            if row.pgid == self.daemon.pgid {
                !own.contains(&row.pid)
            } else {
                self.is_of_the_work(row)
            }
        };
        // One that has ended was in the session that the rest of its group is in.
        let in_session = |row: &ProcessRow| {
            row.sid.map_or_else(
                || {
                    self.groups.iter().any(|group| group.pgid == row.pgid)
                        || rows.iter().any(|mate| {
                            mate.pgid == row.pgid
                                && mate.sid.is_some_and(|sid| sessions.contains(&sid))
                        })
                },
                |sid| sessions.contains(&sid),
            )
        };
        let recorded = |row: &ProcessRow| {
            std::iter::once(self.worker)
                .chain(self.groups.iter().flat_map(|group| &group.anchors))
                .any(|recorded| may_be(host, recorded, row, &sessions))
        };
        let mut possible: BTreeSet<i32> = rows
            .iter()
            .filter(|row| of_the_work(row) && in_session(row) || recorded(row))
            .map(|row| row.pid)
            .collect();
        loop {
            let before = possible.len();
            let ended = ended_groups(rows, &possible);
            for row in rows {
                if (possible.contains(&row.ppid) || ended.contains(&row.pgid)) && of_the_work(row) {
                    possible.insert(row.pid);
                }
            }
            if possible.len() == before {
                return possible;
            }
        }
    }

    /// The PIDs of the supervisor, the daemon and what that one runs in their
    /// group.
    fn supervisors_own(&self, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let mut own = BTreeSet::from([self.daemon.pgid, self.daemon.pid]);
        loop {
            let before = own.len();
            for row in rows.iter().filter(|row| row.pgid == self.daemon.pgid) {
                if row.ppid != self.daemon.pgid && own.contains(&row.ppid) {
                    own.insert(row.pid);
                }
            }
            if own.len() == before {
                return own;
            }
        }
    }

    /// Store what the looks learned, for a later stop to know.
    fn save(&mut self) -> Result<(), String> {
        let stored = self
            .unsaved
            .iter()
            .take_while(|record| self.evidence.store(record))
            .count();
        self.unsaved.drain(..stored);
        if self.unsaved.is_empty() {
            Ok(())
        } else {
            Err(EVIDENCE_NOT_STORED.to_owned())
        }
    }

    /// The PIDs in `rows` that recorded processes prove to be the job's work:
    /// those [`Self::held`] and their descendants.
    fn owned(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let mut owned = self.held(host, rows);
        loop {
            let before = owned.len();
            for row in rows.iter().filter(|row| row.sid.is_some()) {
                if owned.contains(&row.ppid) && self.is_of_the_work(row) {
                    owned.insert(row.pid);
                }
            }
            if owned.len() == before {
                return owned;
            }
        }
    }

    /// The PIDs in `rows` that are the job's work whoever their parent is:
    /// those in its session and those in a verified group.
    fn held(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let proven = self.session_is_the_jobs(host, rows);
        let verified: Vec<&JobGroup> = self
            .groups
            .iter()
            .filter(|group| group.is_verified(host, rows))
            .collect();
        rows.iter()
            .filter(|row| {
                proven && row.sid == Some(self.daemon.pgid) && self.is_of_the_work(row)
                    || verified.iter().any(|group| group.holds(row))
            })
            .map(|row| row.pid)
            .collect()
    }

    /// Whether a recorded process of the job is still in the daemon's session.
    fn session_is_the_jobs(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> bool {
        rows.iter()
            .filter(|row| row.sid == Some(self.daemon.pgid))
            .any(|row| {
                std::iter::once(self.daemon)
                    .chain(std::iter::once(self.worker))
                    .chain(self.groups.iter().flat_map(|group| &group.anchors))
                    .any(|recorded| is_alive(host, recorded, row))
            })
    }

    /// Whether a process of the job's session is part of its work: neither the
    /// supervisor or the daemon, nor a probe the daemon runs.
    const fn is_of_the_work(&self, row: &ProcessRow) -> bool {
        row.pid != self.daemon.pid
            && row.pgid != self.daemon.pgid
            && (row.pid == self.worker.pid || row.ppid != self.daemon.pid)
    }

    /// Whether the process of `row` itself is recorded.
    fn is_recorded(&self, host: &dyn ProcessIdentityHost, row: &ProcessRow) -> bool {
        self.groups
            .iter()
            .filter(|group| group.holds(row))
            .flat_map(|group| &group.anchors)
            .any(|anchor| is_alive(host, anchor, row))
    }

    /// Learn the identities of the owned processes `new`.
    ///
    /// A PID can pass to another process between the look and the capture of
    /// its identity. So the table is read again after the capture, and an
    /// identity is kept only when what was recorded before still proves that
    /// process, alive before and after, to be the job's: one that only its
    /// parent ties to the job must still have that parent. A group that is
    /// still there without such a proof stays known and unverified, also when
    /// the process first seen in it has left another member behind. When one of
    /// `new` or `left` may have gone to a session of its own, that one is known
    /// too. The second table, which covers the sessions of `left`, is given back.
    ///
    /// # Errors
    ///
    /// The table cannot be read again. The groups are then known all the same.
    fn record(
        &mut self,
        host: &dyn ProcessIdentityHost,
        new: &[ProcessRow],
        left: &[ProcessRow],
    ) -> Result<Members, String> {
        let captured: Vec<Option<RecordedProcessIdentity>> = new
            .iter()
            .map(|row| read_process_identity(host, row.pid, ""))
            .collect();
        let table = match self.read(host, &[new, left].concat()) {
            Ok(table) => table,
            Err(reason) => {
                self.know(new);
                return Err(reason);
            }
        };
        let rows = &table.rows;
        let held = self.held(host, rows);
        let owned = self.owned(host, rows);
        let sessions = self.sessions();
        // A capture that failed may have failed because the process was going. The
        // leader of a group can't make a session, so after a capture that worked
        // a leader's PID in a session of its own is another process's.
        let candidates = new.iter().zip(captured.iter().map(Option::as_ref));
        let moved: Vec<ProcessRow> = candidates
            .chain(left.iter().map(|row| (row, None)))
            .filter_map(|(row, identity)| {
                rows.iter().copied().find(|current| {
                    current.pid == row.pid
                        && current.sid == Some(row.pid)
                        && current.sid != row.sid
                        && identity.is_none_or(|known| {
                            row.pid != row.pgid && may_be(host, known, current, &sessions)
                        })
                })
            })
            .collect();
        self.know(&moved);
        for (row, identity) in new.iter().zip(captured) {
            let mut group = rows
                .iter()
                .filter(|current| current.pgid == row.pgid && current.sid == row.sid)
                .peekable();
            if group.peek().is_none() {
                continue;
            }
            let current = group.find(|current| current.pid == row.pid);
            let bound = identity.filter(|identity| {
                identity.pgid == row.pgid
                    && current.is_some_and(|current| {
                        (held.contains(&row.pid)
                            || owned.contains(&row.pid) && current.ppid == row.ppid)
                            && is_alive(host, identity, current)
                    })
            });
            self.learn(row, bound);
        }
        Ok(table)
    }

    /// Know the group of `row`, with `identity` as proof when there is one,
    /// and have it stored.
    fn learn(&mut self, row: &ProcessRow, identity: Option<RecordedProcessIdentity>) {
        let Some(sid) = row.sid else { return };
        if identity.is_none() && self.groups.iter().any(|group| group.holds(row)) {
            return;
        }
        self.unsaved.push(StopRecord::Member {
            pgid: row.pgid,
            sid,
            identity: identity.clone(),
        });
        self.keep(row.pgid, sid, identity);
    }

    /// Know the group, with `identity` as proof when there is one.
    fn keep(&mut self, pgid: i32, sid: i32, identity: Option<RecordedProcessIdentity>) {
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.pgid == pgid && group.sid == sid)
        {
            group.anchors.extend(identity);
        } else {
            self.groups.push(JobGroup {
                pgid,
                sid,
                anchors: identity.into_iter().collect(),
                killed: false,
            });
        }
    }
}

impl JobGroup {
    fn holds(&self, row: &ProcessRow) -> bool {
        row.pgid == self.pgid && row.sid == Some(self.sid)
    }

    fn is_verified(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> bool {
        rows.iter().filter(|row| self.holds(row)).any(|row| {
            self.anchors
                .iter()
                .any(|anchor| is_alive(host, anchor, row))
        })
    }
}

/// The host's wall clock in milliseconds: the one clock two stops share.
fn wall_ms(host: &dyn ProcessIdentityHost) -> u64 {
    Duration::try_from_secs_f64(host.wall_time_secs())
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .unwrap_or_default()
}

/// The groups of the processes of `owned` that ended while `rows` were read.
fn ended_groups(rows: &[ProcessRow], owned: &BTreeSet<i32>) -> BTreeSet<i32> {
    rows.iter()
        .filter(|row| row.sid.is_none() && owned.contains(&row.pid))
        .map(|row| row.pgid)
        .collect()
}

/// Whether `row` is the recorded process, alive in its recorded group: its PID
/// and its birth.
fn is_alive(
    host: &dyn ProcessIdentityHost,
    recorded: &RecordedProcessIdentity,
    row: &ProcessRow,
) -> bool {
    recorded.pid == row.pid
        && recorded.pgid == row.pgid
        && row.sid.is_some()
        && recorded.birth_identity.as_ref().is_some_and(|birth| {
            super::read_birth_identity(host, row.pid).is_ok_and(|current| current == *birth)
        })
}

/// Whether `row` can be the recorded process, in whatever group, or was it until
/// it ended. A probe that fails doesn't rule it out. A process can't go from one
/// of the job's `sessions` to another one, except to one of its own.
fn may_be(
    host: &dyn ProcessIdentityHost,
    recorded: &RecordedProcessIdentity,
    row: &ProcessRow,
    sessions: &BTreeSet<i32>,
) -> bool {
    if recorded.pid != row.pid {
        return false;
    }
    let Some(sid) = row.sid else {
        return recorded.pgid == row.pgid;
    };
    (sid == row.pid || sessions.contains(&sid))
        && match super::read_birth_identity(host, row.pid) {
            Ok(birth) => recorded.birth_identity.as_ref() == Some(&birth),
            Err(reason) => reason != "missing-pid",
        }
}

#[cfg(test)]
mod tests {
    use super::{
        EVIDENCE_NOT_STORED, JobGroups, JobStopRequest, Members, ProcessRow, STOP_TIME_LIMIT,
        TABLE_UNREADABLE, TERMINATE_CONFIRM_TIMEOUT,
    };
    use crate::{
        IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
        ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity,
        TerminateSignal,
    };
    use std::{
        cell::{Cell, OnceCell, RefCell},
        collections::BTreeSet,
        path::{Path, PathBuf},
        time::Duration,
    };

    /// The supervisor's session and group, the daemon in it, the worker, the
    /// wrapper in the worker's group and the reviewer's CLI in its own.
    const SESSION: i32 = 10;
    const DAEMON: i32 = 11;
    const WORKER: i32 = 20;
    const WRAPPER: i32 = 21;
    const CLI: i32 = 30;
    const GRACE: Duration = Duration::from_secs(60);

    #[derive(Clone)]
    struct Process {
        row: ProcessRow,
        birth: u64,
        /// Seconds from its group's TERM to its end; `None` ignores TERM.
        ends_after: Option<u64>,
        ends_at: Option<Duration>,
    }

    /// A process table that answers signals on a clock only `sleep` moves.
    #[derive(Default)]
    struct Table {
        processes: RefCell<Vec<Process>>,
        now: Cell<Duration>,
        signals: RefCell<Vec<(i32, TerminateSignal, u64)>>,
        /// Processes that start at a time.
        arrivals: RefCell<Vec<(Duration, Process)>>,
        unreadable: Cell<bool>,
        /// What one look at the table takes until the first signal.
        look_takes: Cell<Duration>,
        /// A process that takes the place of the one with this PID just before
        /// that PID's birth identity is first probed, once.
        replace: RefCell<Option<(i32, Process)>>,
        /// What the enumeration of the worker's descendants takes.
        enumeration_takes: Cell<Duration>,
        /// Whether the worker's next probe after its coming TERM was stored
        /// fails, once.
        fail_before_term: Cell<bool>,
        /// The looks at the table up to one that takes a time and fails, once.
        failing_look: Cell<Option<(usize, Duration)>>,
        /// A signal that is not delivered before a time.
        undeliverable: Cell<Option<(TerminateSignal, Duration)>>,
        /// What one `ps` probe takes.
        probe_takes: Cell<Duration>,
        probes_until: Cell<Option<Duration>>,
        /// When the evidence can be stored, or from the start.
        storable_from: Cell<Duration>,
        evidence: OnceCell<tempfile::TempDir>,
        /// Who ends at each look, right after `ps` answered, and has started the
        /// next one of a chain: the latest one's PID, and whether each leads a
        /// group of its own.
        chain: Cell<Option<(i32, bool)>>,
        /// What happens at a step: each look takes two, right before `ps` reads
        /// the table and right after it.
        at_step: RefCell<Option<(usize, Change)>>,
        /// Whether the kernel's answer never settles.
        unsettled: Cell<bool>,
        /// The process whose birth can't be read.
        birth_unread: Cell<Option<i32>>,
    }

    type Change = Box<dyn Fn(&mut Vec<Process>)>;

    fn process(pid: i32, parent: i32, group: i32, sid: i32, ends_after: Option<u64>) -> Process {
        Process {
            row: ProcessRow {
                pid,
                ppid: parent,
                pgid: group,
                sid: Some(sid),
            },
            birth: u64::try_from(pid).expect("pid"),
            ends_after,
            ends_at: None,
        }
    }

    /// A running job, its wrapper and its CLI ending as given on a TERM.
    fn job(wrapper: Option<u64>, cli: Option<u64>) -> Table {
        let table = Table::default();
        table.processes.borrow_mut().extend([
            process(SESSION, 1, SESSION, SESSION, None),
            process(DAEMON, SESSION, SESSION, SESSION, None),
            process(WORKER, DAEMON, WORKER, SESSION, Some(0)),
            process(WRAPPER, WORKER, WORKER, SESSION, wrapper),
            process(CLI, WRAPPER, CLI, SESSION, cli),
            // A probe of the daemon's, and a stranger.
            process(40, DAEMON, 40, SESSION, None),
            process(50, 1, 50, 50, None),
        ]);
        table
    }

    impl Table {
        fn row(&self, pid: i32) -> Option<Process> {
            self.processes
                .borrow()
                .iter()
                .find(|process| process.row.pid == pid)
                .cloned()
        }

        fn step(&self) {
            if let Some((steps, change)) = self.at_step.take() {
                if steps == 1 {
                    change(&mut self.processes.borrow_mut());
                } else {
                    self.at_step.replace(Some((steps - 1, change)));
                }
            }
        }

        fn rows(&self) -> Vec<ProcessRow> {
            let processes = self.processes.borrow();
            processes.iter().map(|process| process.row).collect()
        }

        fn end(&self, gone: impl Fn(&Process) -> bool) {
            let mut processes = self.processes.borrow_mut();
            let ended: Vec<i32> = processes
                .iter()
                .filter(|process| gone(process))
                .map(|process| process.row.pid)
                .collect();
            processes.retain(|process| !ended.contains(&process.row.pid));
            for process in processes.iter_mut() {
                if ended.contains(&process.row.ppid) {
                    process.row.ppid = 1;
                }
            }
        }

        fn remove(&self, pids: &[i32]) {
            self.end(|process| pids.contains(&process.row.pid));
        }

        fn signaled(&self) -> Vec<(i32, TerminateSignal)> {
            self.signals
                .borrow()
                .iter()
                .map(|(pgid, signal, _)| (*pgid, *signal))
                .collect()
        }

        fn identity(&self, pid: i32) -> RecordedProcessIdentity {
            crate::read_process_identity(self, pid, "").expect("identity")
        }

        fn groups<'a>(
            &self,
            worker: &'a RecordedProcessIdentity,
            daemon: &'a RecordedProcessIdentity,
        ) -> JobGroups<'a> {
            JobGroups::new(
                worker,
                ProcessIdentityValidationPolicy::ExactCommand,
                daemon,
                self.evidence_path(),
            )
        }

        /// Where the stops store: in a directory made once they can.
        fn evidence_path(&self) -> PathBuf {
            let directory = self
                .evidence
                .get_or_init(|| tempfile::tempdir().expect("evidence"))
                .path()
                .join("registry");
            if self.now.get() >= self.storable_from.get() {
                std::fs::create_dir_all(&directory).expect("registry");
            }
            directory.join("stop.jsonl")
        }

        /// How many records of `kind` the stops stored.
        fn stored(&self, kind: &str) -> usize {
            std::fs::read_to_string(self.evidence_path())
                .unwrap_or_default()
                .matches(&format!("\"record\":\"{kind}\""))
                .count()
        }

        /// Stop the job, for at most `limit`, and confirm it: the outcome's
        /// reason, `terminated` for a proven end.
        fn stop_within(
            &self,
            worker: &RecordedProcessIdentity,
            daemon: &RecordedProcessIdentity,
            limit: Option<Duration>,
        ) -> String {
            let mut groups = self.groups(worker, daemon);
            let stop = groups.stop(
                self,
                &JobStopRequest {
                    log_path: None,
                    caller: "test",
                    reason: "timeout",
                    grace: GRACE,
                    until: limit.map(|limit| self.now.get() + limit),
                },
                &mut || {},
            );
            if stop == Err(STOP_TIME_LIMIT.to_owned()) {
                return STOP_TIME_LIMIT.to_owned();
            }
            let result = groups.confirm_absent(self, None);
            assert_eq!(result.terminated, result.reason == "terminated");
            result.reason
        }

        fn stop(
            &self,
            worker: &RecordedProcessIdentity,
            daemon: &RecordedProcessIdentity,
        ) -> String {
            self.stop_within(worker, daemon, None)
        }
    }

    impl ProcessIdentityHost for Table {
        fn get_pgid(&self, pid: i32) -> Option<i32> {
            self.row(pid).map(|process| process.row.pgid)
        }
        fn probe_ps_identity(&self, pid: i32) -> IdentityProbeOutput {
            if pid == WORKER && self.fail_before_term.get() && self.stored("asking") > 0 {
                self.fail_before_term.set(false);
                return IdentityProbeOutput::Error;
            }
            let end = self.now.get() + self.probe_takes.get();
            let until = self.probes_until.get().unwrap_or(Duration::MAX);
            if end > until {
                self.now.set(until.max(self.now.get()));
                return IdentityProbeOutput::Timeout;
            }
            self.now.set(end);
            self.row(pid).map_or(IdentityProbeOutput::Missing, |_| {
                IdentityProbeOutput::Stdout(format!("Fri Jul  3 17:01:02 2026 job {pid}\n"))
            })
        }
        fn probe_process_birth_identity(&self, pid: i32) -> ProcessBirthIdentityProbeOutput {
            if let Some((_, next)) = self.replace.borrow_mut().take_if(|(old, _)| *old == pid) {
                self.remove(&[pid]);
                self.processes.borrow_mut().push(next);
            }
            if self.birth_unread.get() == Some(pid) {
                return ProcessBirthIdentityProbeOutput::Error;
            }
            self.row(pid)
                .map_or(ProcessBirthIdentityProbeOutput::Missing, |process| {
                    ProcessBirthIdentityProbeOutput::Identity(ProcessBirthIdentity::Darwin {
                        seconds: 1,
                        microseconds: process.birth,
                    })
                })
        }
        fn pgrep_children(&self, _pid: i32) -> Vec<i32> {
            self.now.set(self.now.get() + self.enumeration_takes.get());
            Vec::new()
        }
        fn pgrep_group(&self, pgid: i32) -> Vec<i32> {
            self.processes
                .borrow()
                .iter()
                .filter(|process| process.row.pgid == pgid)
                .map(|process| process.row.pid)
                .collect()
        }
        fn signal_process(&self, _pid: i32, _signal: TerminateSignal) -> bool {
            panic!("no single process is signaled")
        }
        fn signal_group(&self, pgid: i32, signal: TerminateSignal) -> bool {
            let now = self.now.get();
            if self
                .undeliverable
                .get()
                .is_some_and(|(refused, until)| refused == signal && now < until)
            {
                return false;
            }
            self.look_takes.set(Duration::ZERO);
            self.signals
                .borrow_mut()
                .push((pgid, signal, now.as_secs()));
            if signal == TerminateSignal::Term {
                for process in self.processes.borrow_mut().iter_mut() {
                    if process.row.pgid == pgid && process.ends_at.is_none() {
                        process.ends_at = process
                            .ends_after
                            .map(|seconds| now + Duration::from_secs(seconds));
                    }
                }
            }
            self.end(|process| {
                process.row.pgid == pgid && signal == TerminateSignal::Kill
                    || process.ends_at.is_some_and(|end| end <= now)
            });
            true
        }
        fn sleep(&self, duration: Duration) {
            let now = self.now.get() + duration;
            self.now.set(now);
            self.arrivals.borrow_mut().retain(|(at, process)| {
                if *at <= now {
                    self.processes.borrow_mut().push(process.clone());
                }
                *at > now
            });
            self.end(|process| process.ends_at.is_some_and(|end| end <= now));
            self.evidence_path();
        }
        fn monotonic_now(&self) -> Duration {
            self.now.get()
        }
        fn bound_probes(&self, until: Option<Duration>) -> Option<Duration> {
            self.probes_until.replace(until)
        }
        fn wall_time_secs(&self) -> f64 {
            self.now.get().as_secs_f64()
        }
        fn current_pid(&self) -> i32 {
            DAEMON
        }
        fn parent_pid(&self) -> i32 {
            SESSION
        }
        fn parent_of(&self, pid: i32) -> Option<i32> {
            self.row(pid).map(|process| process.row.ppid)
        }
        fn process_table(&self) -> Option<Vec<ProcessRow>> {
            self.now.set(self.now.get() + self.look_takes.get());
            if let Some((looks, takes)) = self.failing_look.take() {
                if looks == 1 {
                    self.now.set(self.now.get() + takes);
                    return None;
                }
                self.failing_look.set(Some((looks - 1, takes)));
            }
            if self.unreadable.get() {
                return None;
            }
            self.step();
            let mut rows = self.rows();
            if let Some((pid, leads)) = self.chain.get()
                && let Some(mut next) = self.row(pid)
            {
                self.remove(&[pid]);
                next.row.pid = (pid + 1).max(100);
                next.row.ppid = 1;
                next.birth += 1;
                if leads {
                    next.row.pgid = next.row.pid;
                }
                self.chain.set(Some((next.row.pid, leads)));
                self.processes.borrow_mut().push(next);
            }
            self.step();
            // The session is asked for once `ps` has ended.
            for row in &mut rows {
                row.sid = self.row(row.pid).and_then(|process| process.row.sid);
            }
            Some(rows)
        }
        fn members_checked(&self, sessions: &BTreeSet<i32>, groups: &BTreeSet<i32>) -> Members {
            let mut rows = self.rows();
            rows.retain(|row| row.is_member(sessions, groups));
            Members {
                rows,
                // macOS says of an unreaped process alone in its group neither
                // that it is there nor that nobody is.
                whole: !self.unsettled.get()
                    && self
                        .rows()
                        .iter()
                        .all(|row| row.sid.is_some() || !groups.contains(&row.pgid)),
            }
        }
        fn list_processes(&self) -> Option<Vec<(i32, String)>> {
            None
        }
        fn resolve_path(&self, path: &str) -> String {
            path.to_owned()
        }
        fn append_kill_log_line(&self, _path: &Path, _line: &str) {}
        fn write_identity_file(&self, _path: &Path, _text: &str) -> Result<(), String> {
            Ok(())
        }
        fn read_identity_file(&self, _path: &Path) -> Option<String> {
            None
        }
        fn remove_file(&self, _path: &Path) {}
        fn is_regular_file(&self, _path: &Path) -> bool {
            false
        }
        fn file_mtime_ns(&self, _path: &Path) -> Option<u64> {
            None
        }
        fn read_text_lossy(&self, _path: &Path) -> Option<String> {
            None
        }
    }

    use TerminateSignal::{Kill, Term};

    #[test]
    fn a_wrapper_gets_the_grace_to_end_its_own_cli() {
        let table = job(Some(5), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // The wrapper ends its CLI at 4 s, with no signal of the job's.
        table.processes.borrow_mut()[4].ends_at = Some(Duration::from_secs(4));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert!(table.now.get() < Duration::from_secs(6), "a fixed delay");
    }

    #[test]
    fn a_cli_that_outlives_its_wrapper_shares_the_one_grace() {
        let table = job(Some(3), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term), (CLI, Kill)]);
        assert_eq!(table.signals.borrow()[2].2, GRACE.as_secs());
        for pid in [SESSION, DAEMON, 40, 50] {
            assert!(table.row(pid).is_some(), "{pid} is not the job's work");
        }
    }

    #[test]
    fn a_wrapper_gone_before_the_stop_leaves_its_cli_accounted_for() {
        let table = job(None, Some(1));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(CLI, Term)]);

        // The same with the worker's PID, and so its group's, another's now.
        let table = job(None, None);
        table.remove(&[WORKER, WRAPPER]);
        let mut stranger = process(WORKER, 1, WORKER, 50, None);
        stranger.birth = 999;
        table.processes.borrow_mut().push(stranger);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(CLI, Term), (CLI, Kill)]);
        assert!(table.row(WORKER).is_some());
    }

    #[test]
    fn a_reviewer_started_during_the_stop_is_ended_too() {
        let table = job(None, Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.arrivals.borrow_mut().extend([
            (
                Duration::from_secs(7),
                process(31, WRAPPER, 31, SESSION, None),
            ),
            // One that left the session, known by its parent alone.
            (Duration::from_secs(8), process(32, 31, 32, 32, None)),
        ]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        let signaled = table.signaled();
        for pgid in [WORKER, 31, 32] {
            assert!(signaled.contains(&(pgid, Kill)), "{pgid}: {signaled:?}");
        }
        assert!(table.row(31).is_none() && table.row(32).is_none());
    }

    #[test]
    fn a_session_no_recorded_process_is_in_is_reported_and_never_signaled() {
        let table = job(None, None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[SESSION, DAEMON, WORKER, WRAPPER, 40]);
        assert_eq!(
            table.stop(&worker, &daemon),
            format!("process-group-unverified:{CLI}")
        );
        assert_eq!(table.signaled(), []);
        let spent = table.now.get();
        assert!(spent < GRACE / 6, "waited {spent:?} for nothing");
    }

    #[test]
    fn a_pid_reused_between_the_look_and_the_capture_is_not_the_jobs() {
        // The CLI's PID passes to a stranger that leads its own session.
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let mut stranger = process(CLI, 1, CLI, CLI, None);
        stranger.birth = 999;
        *table.replace.borrow_mut() = Some((CLI, stranger));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert!(table.row(CLI).is_some());

        // The same for one known by its parent alone, so that the number of
        // its group and session is the stranger's too: reported, not signaled.
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        let mut stranger = process(32, 1, 32, 32, None);
        stranger.birth = 999;
        *table.replace.borrow_mut() = Some((32, stranger));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
        assert!(table.row(32).is_some());
    }

    #[test]
    fn a_group_whose_leader_left_a_member_between_two_looks_stays_known() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        // The leader ends and leaves a member that no later look can tie to
        // the job.
        *table.replace.borrow_mut() = Some((32, process(33, 1, 32, 32, None)));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
        assert!(table.row(33).is_some());
        // A later stop knows it too.
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
    }

    #[test]
    fn a_group_seen_as_the_time_ran_out_is_known_to_a_later_stop() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.processes.borrow_mut().extend([
            process(32, WRAPPER, 32, 32, None),
            process(33, 32, 32, 32, None),
        ]);
        // The second table of the first look uses up the caller's time.
        table.failing_look.set(Some((2, Duration::from_secs(3))));
        let cut = Some(Duration::from_secs(2));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), []);
        table.remove(&[32, WRAPPER]);
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
    }

    #[test]
    fn no_term_is_sent_before_every_known_member_is_stored() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        table.storable_from.set(Duration::from_secs(2));
        // The first looks cannot store what they learn. The stop ends right
        // after the first TERM, which ends the wrapper of the other session.
        let cut = Some(Duration::from_millis(2050));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert_eq!(table.signals.borrow()[0].2, 2);
        assert!(table.row(WRAPPER).is_none() && table.row(32).is_some());
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert!(table.signaled().contains(&(32, Kill)));

        // Evidence that can never be stored lets no TERM out.
        let table = job(Some(0), Some(0));
        table.storable_from.set(Duration::MAX);
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!(table.signaled(), []);
    }

    #[test]
    fn a_resumed_stop_counts_the_grace_from_the_signal() {
        let table = job(None, Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.enumeration_takes.set(Duration::from_secs(40));
        // Cut short before the signal: the next stop still asks the worker.
        let cut = Some(Duration::from_secs(30));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), []);
        // Cut short after it: the enumeration took nothing from the grace.
        let cut = Some(Duration::from_secs(45));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        let signals = table.signals.borrow();
        assert_eq!((signals[0].2, signals[1].0), (80, WORKER));
        assert_eq!(signals.last().expect("KILL").1, Kill);
        assert_eq!(signals.last().expect("KILL").2, 80 + GRACE.as_secs());
    }

    #[test]
    fn a_term_that_was_stored_and_not_sent_is_sent_by_the_next_stop() {
        let table = job(None, Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.fail_before_term.set(true);
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!((table.signaled(), table.stored("asking")), (vec![], 1));
        table.now.set(Duration::from_secs(500));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        let signals = table.signals.borrow();
        assert_eq!(signals[0], (WORKER, Term, 500));
        assert!(signals.contains(&(WORKER, Kill, 500 + GRACE.as_secs())));
    }

    #[test]
    fn a_term_that_was_not_delivered_is_sent_again_with_the_full_grace() {
        let stop = |cut: Option<Duration>| {
            let table = job(None, Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table
                .undeliverable
                .set(Some((Term, Duration::from_secs(5))));
            if cut.is_some() {
                assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
                assert_eq!(table.signaled(), []);
                assert_eq!((table.stored("asking"), table.stored("term")), (1, 0));
                table.now.set(Duration::from_secs(500));
            }
            assert_eq!(table.stop(&worker, &daemon), "terminated");
            assert_eq!(table.stored("asking"), 1);
            table.signals.take()
        };
        // By the same stop, and by a later one.
        for (cut, sent) in [(None, 5), (Some(Duration::from_secs(3)), 500)] {
            let signals = stop(cut);
            assert_eq!(signals[0], (WORKER, Term, sent));
            let killed = signals.iter().find(|(_, signal, _)| *signal == Kill);
            assert_eq!(killed.expect("KILL").2, sent + GRACE.as_secs());
        }
    }

    /// End the worker's group as an ordinary job's, by `until`.
    fn terminate(table: &Table, until: Option<Duration>) -> crate::TerminationResult {
        let worker = table.identity(WORKER);
        table.probe_takes.set(Duration::from_millis(100));
        table.probes_until.set(until);
        let result = crate::terminate_validated_process_group_and_confirm_by(
            table,
            &worker,
            ProcessIdentityValidationPolicy::ExactCommand,
            None,
            "test",
            "timeout",
            until,
        );
        assert_eq!(table.probes_until.get(), until, "the caller's own bound");
        result
    }

    #[test]
    fn an_ordinary_term_is_sent_only_when_its_kill_fits_and_is_then_followed_up() {
        // The wrapper ignores TERM. Two probes of 100 ms come before the first
        // look at the time, and the two of the final validations after it.
        let table = job(None, None);
        let result = terminate(&table, Some(Duration::from_millis(2_300)));
        assert_eq!(
            (result.terminated, result.reason.as_str()),
            (false, STOP_TIME_LIMIT)
        );
        assert_eq!(table.signaled(), []);
        assert_eq!(table.now.get(), Duration::from_millis(400));

        // The KILL's own two probes end past the caller's time.
        let table = job(None, None);
        let result = terminate(&table, Some(Duration::from_millis(2_450)));
        assert!(result.terminated, "{result:?}");
        assert_eq!(table.signaled(), [(WORKER, Term), (WORKER, Kill)]);
        assert!(table.row(WRAPPER).is_none());
    }

    #[test]
    fn an_ordinary_kill_that_is_refused_still_goes_on_to_the_confirmation() {
        // The wrapper ends by itself after the KILL that was not delivered.
        let table = job(Some(3), None);
        table.undeliverable.set(Some((Kill, Duration::MAX)));
        let result = terminate(&table, None);
        assert!(result.terminated, "{result:?}");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
    }

    #[test]
    fn a_group_that_ended_before_its_term_is_not_asked() {
        let table = job(Some(3), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let mut brief = process(31, WRAPPER, 31, SESSION, None);
        brief.ends_at = Some(Duration::from_secs(1));
        table.processes.borrow_mut().push(brief);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term), (CLI, Kill)]);
        assert_eq!((table.stored("asking"), table.stored("term")), (2, 2));
    }

    #[test]
    fn nothing_is_signaled_past_the_callers_time() {
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // The first look alone takes longer.
        table.look_takes.set(Duration::from_secs(20));
        let cut = Some(Duration::from_secs(10));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), []);

        // Nor is the KILL sent, though the grace is over.
        table.look_takes.set(Duration::ZERO);
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        table.now.set(Duration::from_secs(500));
        table.look_takes.set(Duration::from_secs(20));
        let asked = [(WORKER, Term), (CLI, Term)];
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), asked);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled()[2..], [(CLI, Kill)]);
    }

    #[test]
    fn a_stop_cut_short_after_its_term_is_finished_by_a_later_one() {
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // One that left the session and ignores TERM too, its parent the
        // wrapper that the TERM ends.
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        let cut = Some(Duration::from_secs(10));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        let asked = [(WORKER, Term), (CLI, Term), (32, Term)];
        assert_eq!(table.signaled(), asked);
        table.remove(&[SESSION, DAEMON, 40]);

        // Nothing recorded in the row is left. A stop with no time only looks.
        let none = Some(Duration::ZERO);
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop_within(&worker, &daemon, none), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), asked);

        // The next one has what is left of the one grace, and asks no group
        // twice.
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled()[3..], [(CLI, Kill), (32, Kill)]);
        assert_eq!(table.signals.borrow()[3].2, GRACE.as_secs());
        assert!(!table.groups(&worker, &daemon).may_survive(&table));
    }

    #[test]
    fn evidence_that_cannot_be_kept_or_read_ends_no_job() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        std::fs::create_dir(table.evidence_path()).expect("unusable evidence");
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!(table.signaled(), []);
        table.remove(&[WORKER, WRAPPER, CLI]);
        assert_eq!(table.stop(&worker, &daemon), "stop-evidence-unreadable");
    }

    #[test]
    fn slow_looks_take_nothing_from_the_grace() {
        let table = job(Some(50), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.look_takes.set(Duration::from_secs(20));
        // The looks before the TERM alone take 40 of the 60 seconds.
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term)]);
        assert!(table.signals.borrow()[0].2 >= 40, "the looks were quick");
    }

    /// One `ps` may take all the time that a stop has for its looks (#10198).
    #[test]
    fn one_look_that_hangs_ends_no_stop() {
        let request = |limit: Option<Duration>| JobStopRequest {
            log_path: None,
            caller: "test",
            reason: "timeout",
            grace: Duration::from_secs(1),
            until: limit,
        };
        // Whether a stop reaches its look number `hanging`, which hangs. The
        // worker's CLI ignores the TERM, so the stop goes to its KILL.
        let reaches = |hanging: usize| {
            let table = job(Some(0), None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            let hangs = TERMINATE_CONFIRM_TIMEOUT + Duration::from_secs(1);
            table.failing_look.set(Some((hanging, hangs)));
            let mut groups = table.groups(&worker, &daemon);
            let stop = groups.stop(&table, &request(None), &mut || {});
            assert_eq!(stop, Ok(()), "look {hanging}");
            let end = groups.confirm_absent(&table, None);
            assert!(end.terminated, "look {hanging}: {}", end.reason);
            assert!(table.row(CLI).is_none(), "look {hanging}");
            table.failing_look.get().is_none()
        };
        let looks = (1..100).take_while(|look| reaches(*look)).count();
        assert!((10..99).contains(&looks), "{looks} looks");

        // With a `ps` that always hangs, a stop has two looks and signals
        // nothing. A caller's limit that the first uses up allows no second.
        let limit = TERMINATE_CONFIRM_TIMEOUT;
        for (until, reason, took) in [
            (None, TABLE_UNREADABLE, limit * 2),
            (Some(limit), STOP_TIME_LIMIT, limit),
        ] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.unreadable.set(true);
            table.look_takes.set(TERMINATE_CONFIRM_TIMEOUT);
            let mut groups = table.groups(&worker, &daemon);
            let stop = groups.stop(&table, &request(until), &mut || {});
            assert_eq!(stop, Err(reason.to_owned()));
            assert_eq!(table.now.get(), took);
            assert_eq!(table.signaled(), []);

            // The same for the proof that the job is gone.
            table.remove(&[WORKER, WRAPPER, CLI]);
            table.now.set(Duration::ZERO);
            let end = groups.confirm_absent(&table, until);
            assert!(!end.terminated);
            assert_eq!(end.reason, TABLE_UNREADABLE);
            assert_eq!(table.now.get(), took);
        }
    }

    #[test]
    fn a_failed_look_or_an_unverified_worker_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // What the TERM would leave behind is not known, so none is sent.
        table.unreadable.set(true);
        assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
        assert_eq!(table.signaled(), []);
        table.remove(&[WORKER, WRAPPER]);
        assert_eq!(table.stop(&worker, &daemon), "process-table-probe-error");

        let table = job(Some(0), Some(0));
        let mut other = worker;
        other.command_signature = "another command".to_owned();
        assert_eq!(table.stop(&other, &daemon), "command-mismatch");
        assert_eq!(table.signaled(), []);
    }

    #[test]
    fn a_worker_with_no_daemon_left_is_still_stopped_with_its_cli() {
        let table = job(Some(1), Some(2));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[SESSION, DAEMON, 40]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term)]);
    }

    /// The registry goes once the worker had its TERM. The second try knows
    /// what the first asked and found, though nothing of it is stored (#10010).
    #[test]
    fn a_stop_that_lost_its_registry_goes_on_in_a_new_one() {
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let registry = table.evidence_path();
        let registry = registry.parent().expect("registry");
        let mut groups = table.groups(&worker, &daemon);
        let mut stop = |lose: bool| {
            groups.stop(
                &table,
                &JobStopRequest {
                    log_path: None,
                    caller: "test",
                    reason: "timeout",
                    grace: GRACE,
                    until: None,
                },
                &mut || {
                    if lose && registry.exists() {
                        std::fs::remove_dir_all(registry).expect("no registry");
                    }
                },
            )
        };
        assert_eq!(stop(true), Err(EVIDENCE_NOT_STORED.to_owned()));
        assert_eq!(table.signaled(), [(WORKER, TerminateSignal::Term)]);
        std::fs::create_dir_all(registry).expect("a new registry");
        assert_eq!(stop(false), Ok(()));
        assert_eq!(
            table.signaled(),
            [
                (WORKER, TerminateSignal::Term),
                (CLI, TerminateSignal::Term),
                (CLI, TerminateSignal::Kill),
            ]
        );
        assert!(groups.confirm_absent(&table, None).terminated);
    }

    /// A group that has a member all the time, though no process of it lives
    /// from the answer of `ps` to the question for its session (#10202).
    #[test]
    fn a_group_that_only_its_next_process_keeps_alive_is_no_absence() {
        // The group may stay the same, or be each process's own.
        for leads in [false, true] {
            let table = job(Some(0), None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.chain.set(Some((CLI, leads)));
            let reason = table.stop(&worker, &daemon);
            let (last, _) = table.chain.get().expect("chain");
            let last = table.row(last).expect("the chain lives").row;
            // No process of it can be recorded, so nothing is signaled either.
            assert!(
                reason.starts_with("process-group-unverified:"),
                "{leads}: {reason}, alive {last:?}"
            );
            assert_eq!(table.signaled(), [(WORKER, Term)]);
            assert!(table.groups(&worker, &daemon).may_survive(&table));

            // Once it ends, one look is enough to say so.
            let (last, _) = table.chain.take().expect("chain");
            table.remove(&[last]);
            assert!(!table.groups(&worker, &daemon).may_survive(&table));
            assert_eq!(table.stop(&worker, &daemon), "terminated");
        }
    }

    /// The last process of the job goes from one new group to another one
    /// between the two tables of a look.
    #[test]
    fn a_process_that_changes_its_group_during_a_look_is_no_absence() {
        // Within the job's session, or to a session of its own. It was recorded
        // in its first group before, or it was not. It goes while the first
        // table is read, or after that.
        // Then the table may give its old group and its new session. Its identity
        // can't be read in the last case.
        for (sid, recorded, step, unread) in [
            (SESSION, false, 2, false),
            (SESSION, false, 3, false),
            (SESSION, false, 4, false),
            (SESSION, true, 2, false),
            (SESSION, true, 3, false),
            (31, false, 3, false),
            (31, false, 4, false),
            (31, true, 2, false),
            (31, true, 3, false),
            (31, true, 4, false),
            (31, false, 3, true),
        ] {
            let table = job(Some(0), None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.remove(&[WORKER, WRAPPER, CLI]);
            let member = process(31, 1, CLI, SESSION, None);
            table.processes.borrow_mut().push(member);
            let mut groups = table.groups(&worker, &daemon);
            if recorded {
                assert!(groups.may_survive(&table), "{sid}");
                // Somebody new, so that the next look reads two tables.
                let new = process(29, 1, 29, SESSION, None);
                table.processes.borrow_mut().insert(0, new);
            }
            table.birth_unread.set(unread.then_some(31));
            table.at_step.replace(Some((
                step,
                Box::new(move |processes| {
                    let row = &mut processes.last_mut().expect("31").row;
                    (row.pgid, row.sid) = (31, Some(sid));
                }),
            )));
            let live = groups.look(&table).expect("look");
            assert!(table.at_step.borrow().is_none(), "it went during this look");
            assert!(
                live.iter()
                    .any(|group| group.pgid == 31 || step == 4 && group.pgid == CLI),
                "{sid}, {recorded}, {step}: {live:?}"
            );
            table.remove(&[29]);
            assert!(groups.may_survive(&table), "{sid}, {recorded}, {step}");
            assert_eq!(groups.survivor(), Some(31));
            table.remove(&[31]);
            assert!(!groups.may_survive(&table), "{sid}, {recorded}, {step}");
        }
    }

    /// A recorded process joins the supervisor's group. It is still there, and a
    /// signal to that group would end the daemon.
    #[test]
    fn a_member_that_joins_the_supervisors_group_is_reported_and_never_signaled() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let member = process(31, 1, WORKER, SESSION, None);
        table.processes.borrow_mut().push(member);
        // After the first look, which reads two tables.
        table.at_step.replace(Some((
            5,
            Box::new(|processes| processes.last_mut().expect("31").row.pgid = SESSION),
        )));
        let left = format!("process-group-unverified:{SESSION}");
        assert_eq!(table.stop(&worker, &daemon), left);
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != SESSION));
        table.remove(&[31]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");

        // The last one that the CLI started, between the two tables of the look
        // that finds it or before. It may have got the worker's PID.
        for (pid, step) in [(31, 3), (31, 1), (WORKER, 3), (WORKER, 1)] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.remove(&[WORKER, WRAPPER]);
            let mut member = process(pid, CLI, 34, SESSION, None);
            member.birth = 999;
            table.processes.borrow_mut().push(member);
            table.at_step.replace(Some((
                step,
                Box::new(|processes| {
                    processes.last_mut().expect("member").row.pgid = SESSION;
                }),
            )));
            let live = table.groups(&worker, &daemon).look(&table).expect("look");
            assert!(
                live.iter()
                    .any(|group| group.pgid == SESSION && !group.verified),
                "{live:?}"
            );
            assert_eq!(table.stop(&worker, &daemon), left);
            assert_eq!(table.signaled(), [(CLI, Term)]);
            assert!(table.signaled().iter().all(|(pgid, _)| *pgid != SESSION));
        }
    }

    /// The first table finds a recorded process in a new session of its own, and
    /// the second one its successor alone.
    #[test]
    fn a_session_found_by_the_first_table_is_searched_by_the_second() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER, CLI]);
        let member = process(100, 1, 34, SESSION, None);
        table.processes.borrow_mut().push(member);
        let mut groups = table.groups(&worker, &daemon);
        assert!(groups.may_survive(&table));
        {
            let mut processes = table.processes.borrow_mut();
            let row = &mut processes.last_mut().expect("100").row;
            (row.pgid, row.sid) = (100, Some(100));
            // Somebody new, who ends before the second table.
            processes.push(process(29, 1, 29, SESSION, None));
        }
        table.at_step.replace(Some((
            4,
            Box::new(|processes| {
                // `ps` still named them.
                processes.retain(|one| one.row.pid != 29 && one.row.pid != 100);
                processes.push(process(101, 1, 101, 100, None));
            }),
        )));
        let live = groups.look(&table).expect("look");
        assert!(live.iter().any(|group| group.pgid == 101), "{live:?}");
    }

    /// The worker ends as the last one of its group after `ps` named it, and its
    /// child in a session of its own.
    #[test]
    fn a_worker_that_ends_during_the_first_look_still_names_its_child() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WRAPPER, CLI]);
        table
            .processes
            .borrow_mut()
            .push(process(32, WORKER, 32, 32, None));
        table.at_step.replace(Some((
            2,
            Box::new(|processes| {
                processes.retain(|one| one.row.pid != WORKER);
                processes.last_mut().expect("32").row.ppid = 1;
            }),
        )));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert_eq!(table.signaled(), []);
    }

    /// The number of a group that is gone names a later one in another session.
    /// Its leader ends after `ps` named it, and has started the next one.
    #[test]
    fn a_group_that_got_a_known_number_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        let first = process(32, WRAPPER, 32, SESSION, None);
        table.processes.borrow_mut().push(first);
        let mut groups = table.groups(&worker, &daemon);
        assert!(groups.may_survive(&table));
        table.remove(&[32]);
        let later = process(32, WRAPPER, 32, 32, None);
        table.processes.borrow_mut().push(later);
        table.at_step.replace(Some((
            2,
            Box::new(|processes| {
                processes.retain(|one| one.row.pid != 32);
                processes.push(process(33, 1, 32, 32, None));
            }),
        )));
        let live = groups.look(&table).expect("look");
        assert!(live.iter().any(|group| group.pgid == 32), "{live:?}");
        table.remove(&[WORKER, WRAPPER, CLI]);
        assert!(groups.may_survive(&table));
        table.remove(&[33]);
        assert!(!groups.may_survive(&table));
    }

    /// The daemon confirms the end before it reaps the worker.
    #[test]
    fn a_worker_that_waits_for_its_reaper_is_no_survivor() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WRAPPER, CLI]);
        for process in table.processes.borrow_mut().iter_mut() {
            if process.row.pid == WORKER {
                process.row.sid = None;
            }
        }
        assert_eq!(table.groups(&worker, &daemon).look(&table), Ok(vec![]));
    }

    /// A session that a process of the job made stays the job's, whichever group
    /// of it is left.
    #[test]
    fn a_new_group_in_a_known_session_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[WORKER, WRAPPER, CLI, 32]);
        table
            .processes
            .borrow_mut()
            .push(process(33, 1, 33, 32, None));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:33");
        assert_eq!(table.signaled(), []);
    }

    /// A child that only the second table of the look before the TERM names. The
    /// TERM ends its parent, its one tie to the job.
    #[test]
    fn a_child_that_starts_during_a_look_is_known_from_then_on() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.at_step.replace(Some((
            3,
            Box::new(|processes| processes.push(process(32, WRAPPER, 32, 32, None))),
        )));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[WORKER, WRAPPER, CLI]);
        // A later stop loads it.
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert_eq!(table.signaled(), []);
        table.remove(&[32]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
    }

    #[test]
    fn a_probe_that_fails_and_an_answer_that_never_settles_prove_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER, CLI]);
        table.unsettled.set(true);
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), TABLE_UNREADABLE);
        // Nobody can tell whose the session is.
        table.unsettled.set(false);
        table
            .processes
            .borrow_mut()
            .push(process(31, 1, 31, SESSION, None));
        table.birth_unread.set(Some(DAEMON));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:31");
        assert_eq!(table.signaled(), []);

        // Whoever is found is stopped all the same.
        let table = job(Some(0), None);
        table.unsettled.set(true);
        assert_eq!(table.stop(&worker, &daemon), TABLE_UNREADABLE);
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term), (CLI, Kill)]);
        // A recorded process that left, while its birth can't be read.
        let table = job(Some(0), Some(0));
        table.remove(&[WORKER, WRAPPER, CLI]);
        table
            .processes
            .borrow_mut()
            .push(process(31, 1, 34, SESSION, None));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        {
            let mut processes = table.processes.borrow_mut();
            let row = &mut processes.last_mut().expect("31").row;
            assert_eq!(row.pid, 31);
            (row.pgid, row.sid) = (31, Some(31));
        }
        table.birth_unread.set(Some(31));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        assert_eq!(table.signaled(), []);
    }

    /// The PID of one seen in the first table is a stranger's in the second one,
    /// in another group.
    #[test]
    fn a_pid_reused_in_another_group_is_never_signaled() {
        // In a session of its own it may be the same process that went there. No
        // process can go to one that another process leads.
        for (sid, reason) in [(31, "process-group-unverified:31"), (77, "terminated")] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.processes.borrow_mut().extend([
                process(31, WRAPPER, WORKER, SESSION, None),
                process(78, 1, 78, 77, None),
            ]);
            let mut stranger = process(31, 1, sid, sid, None);
            stranger.birth = 999;
            *table.replace.borrow_mut() = Some((31, stranger));
            assert_eq!(table.stop(&worker, &daemon), reason);
            assert!(table.signaled().iter().all(|(pgid, _)| *pgid != sid));
            assert!(table.row(31).is_some());
            // The session of others is not the job's for a later stop either.
            table.remove(&[31]);
            assert_eq!(table.stop(&worker, &daemon), "terminated");
        }
    }

    /// Who left the session is known by its parent alone. That one may end while
    /// the table is read, after `ps` named both.
    #[test]
    fn a_parent_that_ends_during_a_look_still_names_its_child() {
        for (parent, group) in [(WRAPPER, WORKER), (1, CLI)] {
            let table = job(Some(0), None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.processes.borrow_mut().extend([
                process(31, parent, group, SESSION, None),
                process(32, 31, 32, 32, None),
            ]);
            table.at_step.replace(Some((
                2,
                Box::new(|processes| {
                    processes.retain(|one| one.row.pid != 31);
                    processes.last_mut().expect("32").row.ppid = 1;
                }),
            )));
            assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
            assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
            assert!(table.row(32).is_some());
        }
    }

    /// The same for a child that ends itself and leaves its group a member.
    #[test]
    fn a_child_that_ends_during_a_look_still_names_its_group() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table
            .processes
            .borrow_mut()
            .push(process(32, WRAPPER, 32, 32, None));
        table.chain.set(Some((32, false)));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 32));
        // A stranger's group is not the job's, whoever ends in it.
        let table = job(Some(0), Some(0));
        table.chain.set(Some((50, false)));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 50));
    }
}
