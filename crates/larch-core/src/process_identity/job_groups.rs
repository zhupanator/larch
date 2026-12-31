//! Every process group of one background job, stopped and proven gone (#9775).
//!
//! A job's worker leads one process group, but a command it runs can start its
//! own: a reviewer's CLI does. The daemon's supervisor calls `setsid`, so the
//! daemon, the worker and everything below them share one session, whose id is
//! the daemon's process group. No other process can join that session, and its
//! id is not handed out again while it has a member. While a recorded process
//! of the job is still in it, the session therefore names the job's groups even
//! once the wrapper that started them is gone. A descendant that left the
//! session is found through its parent while that parent lives, and through the
//! number of its session once a look saw the process that made it (#10202).
//!
//! What a stop learns is stored before it signals ([`StopEvidence`]), so a
//! later stop can finish one that was cut short. A look whose finds cannot be
//! stored has failed, and nothing is signaled after a failed look.

use super::stop_evidence::{StopEvidence, StopRecord};
use super::{
    ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity, SignalRequest,
    TERMINATE_CONFIRM_TIMEOUT, TerminateSignal, TerminationResult, ValidationResult,
    confirm_process_group_absent_by, confirmation_deadline, descendants_in, patience,
    read_process_identity, rest_until_gone, signal_group_and_descendants, signal_group_from_anchor,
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
/// How often one look records processes: those of its first table, and those
/// that only the table read after that shows. A later one is the next look's.
const RECORD_ROUNDS: usize = 2;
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

/// One live process, as the kernel gives it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessRow {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
    /// When it started, in a unit of the host's. It tells two processes that had one
    /// PID apart, and a parent from a later process that got the parent's PID.
    pub started: i64,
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

/// Somebody who may be the job's work and doesn't lead its group, so that it can
/// make a session. That one then has its PID as its number.
struct Seen {
    pid: i32,
    started: i64,
    stored: bool,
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
    /// Whoever may have made a session since a look saw them.
    seen: Vec<Seen>,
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
    /// Makes the place of the evidence anew, where the caller can do that.
    remake_place: Option<&'a dyn Fn()>,
    /// The members of each group that the last look found alive, when all of these
    /// groups are proven the job's.
    members: Vec<Vec<i32>>,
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
            seen: Vec::new(),
            unsaved: Vec::new(),
            asking: BTreeSet::new(),
            asked: BTreeSet::new(),
            earlier_term_ms: None,
            deadline: None,
            survivor: None,
            remake_place: None,
            members: Vec::new(),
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
                StopRecord::Seen { pid, started } => job.seen.push(Seen {
                    pid,
                    started,
                    stored: true,
                }),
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
        let mut look = Ok(self.first_look(host, request)?);
        request.in_time(host)?;
        // A stop that goes on here has its deadline. Only one that another process
        // began needs the wall clock, which can be set back meanwhile.
        if self.deadline.is_none() {
            self.deadline = self.earlier_term_ms.map(|first| {
                let spent = Duration::from_millis(wall_ms(host).saturating_sub(first));
                host.monotonic_now()
                    .saturating_add(request.grace.saturating_sub(spent))
            });
        }
        let mut worker = validate_process_identity_with_policy(host, self.worker, self.policy);
        let mut is_early = false;
        if worker.ok && !self.asked.contains(&self.worker.pgid) {
            let descendants = self.before_term(host, request, &mut look)?;
            worker = self.ask_worker(host, request, &descendants)?;
            if worker.ok && !self.asked.contains(&self.worker.pgid) {
                // The TERM was not delivered: the next look may ask again.
                is_early = self.rest(host, None);
                look = self.look(host);
            }
        }
        if !worker.ok && !worker.proves_gone(self.worker) {
            return Err(worker.reason);
        }
        let asking = host.monotonic_now();
        let mut unverified = 0;
        let mut had_one_more = false;
        loop {
            tick();
            if let Ok(live) = &look {
                if live.is_empty() {
                    return Ok(());
                }
                if live.iter().any(|group| group.verified) {
                    unverified = 0;
                } else if !is_early {
                    // An early look takes none of the time a group has to be verified.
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
            is_early = self.rest(host, Some(deadline).filter(|deadline| now < *deadline));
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

    /// The look before the TERM: a wrapper that dies of it takes with it the only
    /// link to a child that left the session.
    fn first_look(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
    ) -> Result<Vec<LiveGroup>, String> {
        let started = host.monotonic_now();
        let mut had_one_more = false;
        loop {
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
                Err(reason) => {
                    if let (true, Some(remake)) = (reason == EVIDENCE_NOT_STORED, self.remake_place)
                    {
                        remake();
                    }
                    self.rest(host, request.until);
                }
                Ok(live) => return Ok(live),
            }
        }
    }

    /// The worker's descendants in a table read just before the first TERM, which may
    /// end a wrapper that is the one tie to a child started since the last look. So
    /// whoever is new in that table is recorded. When a read fails, `look` is taken
    /// again, and no signal is sent before all of it succeeds, also when the worker
    /// has ended meanwhile.
    ///
    /// # Errors
    ///
    /// The table can't be read or the evidence can't be stored for as long as a
    /// first look tries, or [`STOP_TIME_LIMIT`].
    fn before_term(
        &mut self,
        host: &dyn ProcessIdentityHost,
        request: &JobStopRequest<'_>,
        look: &mut Result<Vec<LiveGroup>, String>,
    ) -> Result<Vec<i32>, String> {
        let started = host.monotonic_now();
        let mut had_one_more = false;
        loop {
            if let Some(mut rows) = host.process_table() {
                let descendants = descendants_in(host, &rows, self.worker.pid);
                let learned = self.learn_from(host, &mut rows);
                self.save()?;
                if learned.is_ok() {
                    return Ok(descendants);
                }
            }
            request.in_time(host)?;
            if host.monotonic_now() >= started.saturating_add(TERMINATE_CONFIRM_TIMEOUT)
                && !one_more_look(TABLE_UNREADABLE, &mut had_one_more)
            {
                return Err(TABLE_UNREADABLE.to_owned());
            }
            *look = Ok(self.first_look(host, request)?);
        }
    }

    /// Before each new try of a stop that has signaled nobody yet, because it can't
    /// store its evidence, call `remake`.
    pub fn remake_place_with(&mut self, remake: &'a dyn Fn()) {
        self.remake_place = Some(remake);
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
            self.rest(host, None);
        }
    }

    /// Wait for the next look: [`JOB_GROUPS_POLL`], but not past `until`, and less
    /// once everybody whom the last look found in one of the groups is gone: the next
    /// group may be waiting for its TERM. That they are gone is proven by the next look
    /// alone.
    /// Whether the pause was less.
    fn rest(&self, host: &dyn ProcessIdentityHost, until: Option<Duration>) -> bool {
        let end = host.monotonic_now().saturating_add(JOB_GROUPS_POLL);
        rest_until_gone(
            host,
            &self.members,
            until.map_or(end, |until| end.min(until)),
        )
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
        descendants: &[i32],
    ) -> Result<ValidationResult, String> {
        request.in_time(host)?;
        self.store_asking(self.worker.pgid)?;
        let signaled = signal_group_and_descendants(
            host,
            &SignalRequest {
                log_path: request.log_path,
                recorded: self.worker,
                descendants,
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
        self.members.clear();
        let mut rows = host.process_table().ok_or(TABLE_UNREADABLE)?;
        if let Some(row) = rows.iter().find(|row| is_alive(host, self.worker, row))
            && !self.is_recorded(host, row)
        {
            self.keep(row.pgid, row.sid, Some(self.worker.clone()));
        }
        let possible = match self.learn_from(host, &mut rows) {
            Ok(possible) => possible,
            Err(reason) => {
                // This may be the stop's last look, and a later stop has no
                // other trace of a group whose leader and parent are gone by
                // then.
                let _ = self.save();
                return Err(reason);
            }
        };
        let mut live: Vec<LiveGroup> = self
            .groups
            .iter()
            .filter(|group| rows.iter().any(|row| group.holds(row)))
            .map(|group| LiveGroup {
                pgid: group.pgid,
                verified: group.is_verified(host, &rows),
            })
            .collect();
        // Nothing proves whose the others are: a group that started or changed
        // since the first table, or one in a session with no recorded process
        // left in it, whose number may be a later one's.
        // The same for a recorded member in a group that isn't the job's.
        let astray = rows.iter().filter(|row| self.is_member(host, row)).copied();
        for row in possible.into_iter().chain(astray) {
            if live.iter().all(|group| group.pgid != row.pgid) {
                live.push(LiveGroup {
                    pgid: row.pgid,
                    verified: false,
                });
            }
        }
        self.survivor = live.first().map(|group| group.pgid);
        self.save()?;
        if live.iter().all(|group| group.verified) {
            let members = |group: &LiveGroup| {
                let members = rows.iter().filter(|row| row.pgid == group.pgid);
                members.map(|row| row.pid).collect()
            };
            self.members = live.iter().map(members).collect();
        }
        Ok(live)
    }

    /// Record whom `rows` proves to be the job's, and know whoever may be. To
    /// record somebody takes a newer table, which `rows` then is. Gives those in
    /// it who may be the job's.
    ///
    /// # Errors
    ///
    /// The table cannot be read again. The groups are then known all the same.
    fn learn_from(
        &mut self,
        host: &dyn ProcessIdentityHost,
        rows: &mut Vec<ProcessRow>,
    ) -> Result<Vec<ProcessRow>, String> {
        let mut possible = self.see(rows);
        for _ in 0..RECORD_ROUNDS {
            let owned = self.owned(host, rows);
            let new: Vec<ProcessRow> = rows
                .iter()
                .filter(|row| owned.contains(&row.pid) && !self.is_recorded(host, row))
                .copied()
                .collect();
            if new.is_empty() {
                break;
            }
            let recorded = self.record(host, &new);
            self.know(&possible);
            *rows = recorded?;
            possible = self.see(rows);
        }
        self.know(&possible);
        Ok(possible)
    }

    /// Whoever in `rows` may be the job's work: those in a session of the job, their
    /// descendants, and whoever is in a session that these are in or may have made.
    /// That authorizes no signal: only [`Self::owned`] is proof.
    fn see(&mut self, rows: &[ProcessRow]) -> Vec<ProcessRow> {
        let mut sessions = self.sessions(rows);
        let possible = loop {
            let members = rows
                .iter()
                .filter(|row| sessions.contains(&row.sid) && self.is_of_the_work(row))
                .map(|row| row.pid)
                .collect();
            let members = Self::with_descendants(members, rows, |row, _| self.is_of_the_work(row));
            let possible: Vec<ProcessRow> = rows
                .iter()
                .filter(|row| members.contains(&row.pid))
                .copied()
                .collect();
            let before = sessions.len();
            for row in &possible {
                if !self.is_foreign(row.sid) {
                    sessions.insert(row.sid);
                }
                if row.pid != row.pgid {
                    sessions.insert(row.pid);
                }
            }
            if sessions.len() == before {
                break possible;
            }
        };
        for row in possible.iter().filter(|row| row.pid != row.pgid) {
            let is_known = |seen: &Seen| (seen.pid, seen.started) == (row.pid, row.started);
            if !self.seen.iter().any(is_known) {
                self.seen.push(Seen {
                    pid: row.pid,
                    started: row.started,
                    stored: false,
                });
            }
        }
        possible
    }

    /// Know the groups of `rows` outside the daemon's session. Their tie to the
    /// job may be gone at the next look.
    fn know(&mut self, rows: &[ProcessRow]) {
        for row in rows.iter().filter(|row| row.sid != self.daemon.pgid) {
            self.learn(row, None);
        }
    }

    /// The daemon's session, those of the known groups, and those that somebody of
    /// [`Self::seen`] may have made. One of these last is not the job's when a
    /// process that started at another time leads it.
    fn sessions(&self, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let made = self.seen.iter().filter(|seen| {
            rows.iter().all(|row| {
                (row.pid, row.sid) != (seen.pid, seen.pid) || row.started == seen.started
            })
        });
        made.map(|seen| seen.pid)
            .chain(self.groups.iter().map(|group| group.sid))
            .filter(|sid| !self.is_foreign(*sid))
            .chain(std::iter::once(self.daemon.pgid))
            .collect()
    }

    /// Whether session `sid` is one that the worker is in and that isn't the
    /// daemon's. The worker didn't make it, so it has others in it.
    fn is_foreign(&self, sid: i32) -> bool {
        sid != self.daemon.pgid
            && self
                .groups
                .iter()
                .filter(|group| group.sid == sid)
                .flat_map(|group| &group.anchors)
                .any(|anchor| {
                    anchor.pid == self.worker.pid
                        && anchor.birth_identity == self.worker.birth_identity
                })
    }

    /// Store what the looks learned, for a later stop to know.
    fn save(&mut self) -> Result<(), String> {
        for seen in self.seen.iter_mut().filter(|seen| !seen.stored) {
            self.unsaved.push(StopRecord::Seen {
                pid: seen.pid,
                started: seen.started,
            });
            seen.stored = true;
        }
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
        // The parent may have ended, and its number may be a later process's.
        Self::with_descendants(self.held(host, rows), rows, |row, parent| {
            self.is_of_the_work(row) && parent.started <= row.started
        })
    }

    /// `work` and its descendants in `rows`, as far as `is_child` agrees, asked for
    /// a process and the one that has the PID of its parent.
    fn with_descendants(
        mut work: BTreeSet<i32>,
        rows: &[ProcessRow],
        is_child: impl Fn(&ProcessRow, &ProcessRow) -> bool,
    ) -> BTreeSet<i32> {
        loop {
            let before = work.len();
            for row in rows {
                if work.contains(&row.ppid)
                    && !work.contains(&row.pid)
                    && let Some(parent) = rows.iter().find(|parent| parent.pid == row.ppid)
                    && is_child(row, parent)
                {
                    work.insert(row.pid);
                }
            }
            if work.len() == before {
                return work;
            }
        }
    }

    /// The PIDs in `rows` that are the job's work whoever their parent is:
    /// those in its session, those in a verified group, and a recorded member
    /// that went to another group or session. Outside the daemon's session others
    /// may be in the group, unless the member leads it.
    fn held(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> BTreeSet<i32> {
        let proven = self.session_is_the_jobs(host, rows);
        let verified: Vec<&JobGroup> = self
            .groups
            .iter()
            .filter(|group| group.is_verified(host, rows))
            .collect();
        rows.iter()
            .filter(|row| {
                proven && row.sid == self.daemon.pgid && self.is_of_the_work(row)
                    || verified.iter().any(|group| group.holds(row))
                    || self.is_of_the_work(row)
                        && (row.pid == row.pgid || row.sid == self.daemon.pgid)
                        && self.is_member(host, row)
            })
            .map(|row| row.pid)
            .collect()
    }

    /// Whether `row` is a recorded member, whatever group it is in by now.
    fn is_member(&self, host: &dyn ProcessIdentityHost, row: &ProcessRow) -> bool {
        self.groups
            .iter()
            .flat_map(|group| &group.anchors)
            .any(|anchor| is_same_process(host, anchor, row))
    }

    /// Whether a recorded process of the job is still in the daemon's session.
    fn session_is_the_jobs(&self, host: &dyn ProcessIdentityHost, rows: &[ProcessRow]) -> bool {
        rows.iter()
            .filter(|row| row.sid == self.daemon.pgid)
            .any(|row| {
                std::iter::once(self.daemon)
                    .chain(std::iter::once(self.worker))
                    .chain(self.groups.iter().flat_map(|group| &group.anchors))
                    .any(|recorded| is_alive(host, recorded, row))
            })
    }

    /// Whether a process of the job's session is part of its work: neither the
    /// supervisor or the daemon, nor a probe the daemon runs. Nobody in the
    /// supervisor's group is: a signal to it would end the daemon.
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
    /// the process first seen in it has left another member behind. Gives the
    /// second table.
    ///
    /// # Errors
    ///
    /// The table cannot be read again. The groups are then known all the same.
    fn record(
        &mut self,
        host: &dyn ProcessIdentityHost,
        new: &[ProcessRow],
    ) -> Result<Vec<ProcessRow>, String> {
        let captured: Vec<Option<RecordedProcessIdentity>> = new
            .iter()
            .map(|row| {
                read_process_identity(host, row.pid, "")
                    .filter(|identity| identity.pgid == row.pgid)
            })
            .collect();
        let Some(rows) = host.process_table() else {
            for row in new {
                self.learn(row, None);
            }
            return Err(TABLE_UNREADABLE.to_owned());
        };
        let held = self.held(host, &rows);
        let owned = self.owned(host, &rows);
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
                current.is_some_and(|current| {
                    (held.contains(&row.pid)
                        || owned.contains(&row.pid) && current.ppid == row.ppid)
                        && is_alive(host, identity, current)
                })
            });
            self.learn(row, bound);
        }
        Ok(rows)
    }

    /// Know the group of `row`, with `identity` as proof when there is one,
    /// and have it stored.
    fn learn(&mut self, row: &ProcessRow, identity: Option<RecordedProcessIdentity>) {
        if identity.is_none() && self.groups.iter().any(|group| group.holds(row)) {
            return;
        }
        self.unsaved.push(StopRecord::Member {
            pgid: row.pgid,
            sid: row.sid,
            identity: identity.clone(),
        });
        self.keep(row.pgid, row.sid, identity);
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
    const fn holds(&self, row: &ProcessRow) -> bool {
        row.pgid == self.pgid && row.sid == self.sid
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

/// Whether `row` is the recorded process: its PID, its group and its birth.
fn is_alive(
    host: &dyn ProcessIdentityHost,
    recorded: &RecordedProcessIdentity,
    row: &ProcessRow,
) -> bool {
    recorded.pgid == row.pgid && is_same_process(host, recorded, row)
}

/// Whether `row` is the recorded process, whatever group it is in by now: its
/// PID and its birth.
fn is_same_process(
    host: &dyn ProcessIdentityHost,
    recorded: &RecordedProcessIdentity,
    row: &ProcessRow,
) -> bool {
    recorded.pid == row.pid
        && recorded.birth_identity.as_ref().is_some_and(|birth| {
            super::read_birth_identity(host, row.pid).is_ok_and(|current| current == *birth)
        })
}

#[cfg(test)]
mod tests {
    use super::super::collect_descendants;
    use super::{
        EVIDENCE_NOT_STORED, JOB_GROUPS_POLL, JobGroups, JobStopRequest, ProcessRow,
        STOP_TIME_LIMIT, TABLE_UNREADABLE, TERMINATE_CONFIRM_TIMEOUT, rest_until_gone,
    };
    use crate::{
        IdentityProbeOutput, ProcessBirthIdentity, ProcessBirthIdentityProbeOutput,
        ProcessIdentityHost, ProcessIdentityValidationPolicy, RecordedProcessIdentity,
        TerminateSignal,
    };
    use std::{
        cell::{Cell, OnceCell, RefCell},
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

    type Change = Box<dyn FnOnce(&Table)>;

    /// A process table that answers signals on a clock only `sleep` moves.
    #[derive(Default)]
    struct Table {
        processes: RefCell<Vec<Process>>,
        now: Cell<Duration>,
        /// By how much the wall clock was set back.
        wall_set_back: Cell<Duration>,
        signals: RefCell<Vec<(i32, TerminateSignal, u64)>>,
        /// Processes that start at a time.
        arrivals: RefCell<Vec<(Duration, Process)>>,
        unreadable: Cell<bool>,
        /// What one look at the table takes until the first signal.
        look_takes: Cell<Duration>,
        /// A process that takes the place of the one with this PID just before
        /// that PID's birth identity is first probed, once.
        replace: RefCell<Option<(i32, Process)>>,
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
        /// What happens just before the table is read for the nth time, once.
        next_change: RefCell<Option<(usize, Change)>>,
        /// The looks at the table so far.
        looks: Cell<usize>,
        /// The hour in which `ps` prints each start: the system's time zone.
        zone: Cell<u64>,
        /// A process whose birth can't be read from one time to another.
        birthless: Cell<Option<(i32, Duration, Duration)>>,
        evidence: OnceCell<tempfile::TempDir>,
    }

    fn process(pid: i32, parent: i32, group: i32, sid: i32, ends_after: Option<u64>) -> Process {
        Process {
            row: ProcessRow {
                pid,
                ppid: parent,
                pgid: group,
                sid,
                started: 0,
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

        fn start(&self, process: Process) {
            self.processes.borrow_mut().push(process);
        }

        /// Have `pid` go to another group, and session.
        fn go(&self, pid: i32, group: i32, session: i32) {
            for process in self.processes.borrow_mut().iter_mut() {
                if process.row.pid == pid {
                    (process.row.pgid, process.row.sid) = (group, session);
                }
            }
        }

        /// Have `change` happen before the nth table from now.
        fn before_table(&self, tables: usize, change: impl FnOnce(&Self) + 'static) {
            self.next_change.replace(Some((tables, Box::new(change))));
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
                let hour = 10 + self.zone.get();
                IdentityProbeOutput::Stdout(format!("Fri Jul  3 {hour}:01:02 2026 job {pid}\n"))
            })
        }
        fn probe_process_birth_identity(&self, pid: i32) -> ProcessBirthIdentityProbeOutput {
            if let Some((_, next)) = self.replace.borrow_mut().take_if(|(old, _)| *old == pid) {
                self.remove(&[pid]);
                self.processes.borrow_mut().push(next);
            }
            let now = self.now.get();
            if let Some((unread, from, to)) = self.birthless.get()
                && (unread == pid && from <= now && now < to)
            {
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
            let set_back = self.wall_set_back.get();
            self.now.get().saturating_sub(set_back).as_secs_f64()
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
            self.looks.set(self.looks.get() + 1);
            let change = self.next_change.take();
            match change {
                Some((1, change)) => change(self),
                later => {
                    let later = later.map(|(tables, change)| (tables - 1, change));
                    self.next_change.replace(later);
                }
            }
            self.now.set(self.now.get() + self.look_takes.get());
            if let Some((looks, takes)) = self.failing_look.take() {
                if looks == 1 {
                    self.now.set(self.now.get() + takes);
                    return None;
                }
                self.failing_look.set(Some((looks - 1, takes)));
            }
            (!self.unreadable.get()).then(|| {
                self.processes
                    .borrow()
                    .iter()
                    .map(|process| ProcessRow {
                        started: i64::try_from(process.birth).expect("birth"),
                        ..process.row
                    })
                    .collect()
            })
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
    fn a_stop_looks_again_as_soon_as_everybody_it_saw_is_gone() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert!(table.now.get() < JOB_GROUPS_POLL, "{:?}", table.now);

        // Somebody started meanwhile, whom no look has seen, is found all the same.
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.arrivals.borrow_mut().push((
            Duration::from_millis(1),
            process(31, SESSION, 31, SESSION, Some(0)),
        ));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert!(
            table.signaled().contains(&(31, Term)),
            "{:?}",
            table.signaled()
        );
        assert!(table.row(31).is_none(), "left alive");
    }

    #[test]
    fn a_pause_that_ends_early_costs_neither_looks_nor_a_groups_time_to_be_verified() {
        // The worker's group ends at once, of the TERM or by itself when that isn't
        // delivered. The CLI's can't be verified before the look after the third full
        // pause.
        let from = Duration::from_millis(1);
        for is_delivered in [true, false] {
            let table = job(Some(0), None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table
                .birthless
                .set(Some((CLI, from, JOB_GROUPS_POLL * 5 / 2)));
            let mut expected = vec![(CLI, Term), (CLI, Kill)];
            if is_delivered {
                expected.insert(0, (WORKER, Term));
            } else {
                table.undeliverable.set(Some((Term, from)));
                for process in &mut table.processes.borrow_mut()[2..4] {
                    process.ends_at = Some(from);
                }
            }
            assert_eq!(table.stop(&worker, &daemon), "terminated", "{is_delivered}");
            assert_eq!(table.signaled(), expected);
        }

        // Only the kernel's word that somebody is gone ends a pause early.
        for (is_refused, is_alive) in [(true, true), (false, true), (false, false)] {
            let table = job(None, None);
            if is_refused {
                table
                    .birthless
                    .set(Some((CLI, Duration::ZERO, Duration::MAX)));
            }
            if !is_alive {
                table.remove(&[CLI]);
            }
            let is_early = rest_until_gone(&table, &[vec![CLI]], JOB_GROUPS_POLL);
            assert_eq!(is_early, !is_alive, "refused: {is_refused}");
            assert_eq!(table.now.get() < JOB_GROUPS_POLL, !is_alive);
        }

        // As long as somebody of each group lives, or the table can't be read, no look
        // comes before its time.
        for case in ["alive", "unreadable"] {
            let table = job(None, None);
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.processes.borrow_mut()[2].ends_after = None;
            table.unreadable.set(case == "unreadable");
            let time = JOB_GROUPS_POLL * 20;
            let _ = table.stop_within(&worker, &daemon, Some(time));
            assert!(
                (15..=30).contains(&table.looks.get()),
                "{case}: {}",
                table.looks.get()
            );
        }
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
        let cut = Some(Duration::from_millis(2003));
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
    fn the_descendants_come_from_one_read_of_the_table() {
        let table = job(None, None);
        // A child of the stranger's.
        table.start(process(51, 50, 51, 50, None));
        // The parent of 52 ended, and a later process of the job has its PID.
        table.start(process(52, 31, 52, 52, None));
        let mut later = process(31, WRAPPER, 31, SESSION, None);
        later.birth = 900;
        table.start(later);
        assert_eq!(collect_descendants(&table, WORKER), [31, CLI, WRAPPER]);
        assert_eq!(collect_descendants(&table, 50), [51]);
        // As with `pgrep`, larch itself, here the daemon, and whoever it started are
        // left out.
        assert_eq!(collect_descendants(&table, SESSION), [] as [i32; 0]);
        assert_eq!(table.looks.get(), 3);
    }

    #[test]
    fn a_resumed_stop_counts_the_grace_from_the_signal() {
        let table = job(None, Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        // The nth read of the table, the one for the worker's descendants, takes long.
        let slow = |reads: usize| {
            table.before_table(reads, |table| {
                table.now.set(table.now.get() + Duration::from_secs(40));
            });
        };
        // Cut short before the signal: the next stop still asks the worker.
        slow(3);
        let cut = Some(Duration::from_secs(30));
        assert_eq!(table.stop_within(&worker, &daemon, cut), STOP_TIME_LIMIT);
        assert_eq!(table.signaled(), []);
        // Cut short after it: the enumeration took nothing from the grace. Everybody
        // is recorded by now, so one read less comes before it.
        slow(2);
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
        // Also when a read of the table before it failed.
        for failing in [None, Some((2, Duration::ZERO)), Some((3, Duration::ZERO))] {
            let table = job(None, Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            assert!(table.groups(&worker, &daemon).may_survive(&table));
            table.failing_look.set(failing);
            table.fail_before_term.set(true);
            assert_eq!(table.stop(&worker, &daemon), "process-group-still-live");
            assert_eq!((table.signaled(), table.stored("asking")), (vec![], 1));
            table.failing_look.set(None);
            table.now.set(Duration::from_secs(500));
            assert_eq!(table.stop(&worker, &daemon), "terminated");
            let signals = table.signals.borrow();
            assert_eq!(signals[0], (WORKER, Term, 500));
            assert!(signals.contains(&(WORKER, Kill, 500 + GRACE.as_secs())));
        }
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

    /// A stop without its registry signals nobody. It goes on at its next look when
    /// there is one again: here made by its caller, there by somebody else.
    #[test]
    fn a_stop_goes_on_as_soon_as_its_registry_is_back() {
        for is_the_callers in [true, false] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            let registry = table.evidence_path();
            let registry = registry.parent().expect("registry");
            let back = Duration::from_secs(1);
            // The caller's first tries fail as well.
            let tries = Cell::new(0);
            let remake = || {
                tries.set(tries.get() + 1);
                if is_the_callers && tries.get() == 3 {
                    std::fs::create_dir_all(registry).expect("a new registry");
                }
            };
            std::fs::remove_dir_all(registry).expect("no registry");
            table
                .storable_from
                .set(if is_the_callers { Duration::MAX } else { back });
            let mut groups = table.groups(&worker, &daemon);
            if is_the_callers {
                groups.remake_place_with(&remake);
            }
            let request = JobStopRequest {
                log_path: None,
                caller: "test",
                reason: "timeout",
                grace: GRACE,
                until: None,
            };
            assert_eq!(groups.stop(&table, &request, &mut || {}), Ok(()));
            assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term)]);
            let last = if is_the_callers {
                JOB_GROUPS_POLL * 4
            } else {
                back + JOB_GROUPS_POLL
            };
            let first = if is_the_callers {
                JOB_GROUPS_POLL * 3
            } else {
                back
            };
            assert!((first..last).contains(&table.now.get()), "{:?}", table.now);
        }
    }

    /// The registry goes once the worker had its TERM. The second try knows
    /// what the first asked and found, though nothing of it is stored (#10010).
    /// It gives no new grace either, also when the wall clock was set back (#9940).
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
        table.wall_set_back.set(table.now.get());
        assert_eq!(stop(false), Ok(()));
        // The grace was spent while nothing could be stored.
        let signals = table.signals.borrow().clone();
        assert!(signals[1].2 > GRACE.as_secs(), "{signals:?}");
        assert!(signals[2].2 < signals[1].2 + 5, "{signals:?}");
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

    /// The job with its worker gone and one process of it left: 31, in the CLI's
    /// group, with no parent that ties it to the job.
    fn one_left() -> (Table, RecordedProcessIdentity, RecordedProcessIdentity) {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER, CLI]);
        table.start(process(31, 1, CLI, SESSION, None));
        (table, worker, daemon)
    }

    /// The last process of the job goes to another group between the two tables
    /// of the look that finds it, or before the next look (#10202).
    #[test]
    fn a_process_that_changes_its_group_is_no_absence() {
        for sid in [SESSION, 31] {
            for tables in [2, 3] {
                let (table, worker, daemon) = one_left();
                table.before_table(tables, move |table| table.go(31, 31, sid));
                let mut groups = table.groups(&worker, &daemon);
                for look in 1..4 {
                    assert!(groups.may_survive(&table), "{sid}, {tables}, {look}");
                }
                assert!(table.next_change.borrow().is_none());
                assert_eq!(groups.survivor(), Some(31));
                // The same for a later stop, from the evidence.
                assert!(table.groups(&worker, &daemon).may_survive(&table));
                table.remove(&[31]);
                assert!(!groups.may_survive(&table));
                assert!(!table.groups(&worker, &daemon).may_survive(&table));
            }
        }
    }

    /// The system's time zone changes while the job runs (#9944).
    #[test]
    fn a_job_is_stopped_in_another_time_zone_than_it_started_in() {
        let table = job(Some(0), None);
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.zone.set(3);
        assert_ne!(table.identity(WORKER).start_time, worker.start_time);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term), (CLI, Term), (CLI, Kill)]);
    }

    /// The job with 31 in the wrapper's group, which a look recorded there.
    fn recorded_child() -> (Table, RecordedProcessIdentity, RecordedProcessIdentity) {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.start(process(31, WRAPPER, WORKER, SESSION, None));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        (table, worker, daemon)
    }

    /// It calls `setsid` and its parent ends before the next look (#9944).
    #[test]
    fn a_recorded_child_that_makes_a_session_is_followed_and_stopped() {
        let (table, worker, daemon) = recorded_child();
        table.go(31, 31, 31);
        table.remove(&[WORKER, WRAPPER, CLI]);
        let mut groups = table.groups(&worker, &daemon);
        assert!(groups.has_verified_survivor(&table));
        let result = groups.confirm_absent(&table, None);
        assert_eq!(result.reason, "process-group-still-live:31");
        // Its own child is the job's then, also for a later stop.
        table.start(process(32, 31, 32, 32, None));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(
            table.signaled(),
            [(31, Term), (32, Term), (31, Kill), (32, Kill)]
        );

        // Another process with its number is not followed.
        let (table, worker, daemon) = recorded_child();
        table.remove(&[WORKER, WRAPPER, CLI, 31]);
        let mut stranger = process(31, 1, 31, 31, None);
        stranger.birth = 999;
        table.start(stranger);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), []);
        assert!(table.row(31).is_some());
    }

    /// A leader can't make a session before it has joined another group. Its parent
    /// is gone by then (#10064).
    #[test]
    fn a_recorded_leader_is_followed_through_another_group_into_its_own_session() {
        for looked in [false, true] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            table.start(process(31, WRAPPER, 31, SESSION, None));
            assert!(table.groups(&worker, &daemon).may_survive(&table));
            table.go(31, WORKER, SESSION);
            if looked {
                assert!(table.groups(&worker, &daemon).may_survive(&table));
            }
            table.go(31, 31, 31);
            table.remove(&[WORKER, WRAPPER, CLI]);
            assert_eq!(table.stop(&worker, &daemon), "terminated", "{looked}");
            assert_eq!(table.signaled(), [(31, Term), (31, Kill)]);
        }
    }

    /// A signal to that group would end the daemon, so nobody is signaled (#10064).
    #[test]
    fn a_recorded_child_in_the_supervisors_group_is_reported_and_not_signaled() {
        let (table, worker, daemon) = recorded_child();
        table.go(31, SESSION, SESSION);
        table.remove(&[WORKER, WRAPPER, CLI]);
        let unverified = format!("process-group-unverified:{SESSION}");
        assert_eq!(table.stop(&worker, &daemon), unverified);
        assert_eq!(table.signaled(), []);
        table.remove(&[31]);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
    }

    /// The worker is in a session with others, and its child joins their group: a
    /// signal to that one would end them.
    #[test]
    fn a_recorded_child_in_a_strangers_group_is_reported_and_not_signaled() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[CLI]);
        table.go(WORKER, WORKER, 50);
        table.go(WRAPPER, WORKER, 50);
        let mut groups = table.groups(&worker, &daemon);
        assert!(groups.may_survive(&table));
        table.remove(&[WORKER]);
        table.go(WRAPPER, 50, 50);
        assert!(groups.may_survive(&table) && !groups.has_verified_survivor(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:50");
        assert_eq!(table.signaled(), []);
        // The others there are not the job's.
        table.remove(&[WRAPPER]);
        assert!(!groups.may_survive(&table));
    }

    /// It makes a session, starts a child there and ends, as a daemon does.
    #[test]
    fn a_child_left_in_a_new_session_is_no_absence() {
        for tables in [2, 3] {
            let (table, worker, daemon) = one_left();
            table.before_table(tables, |table| {
                table.remove(&[31]);
                table.start(process(32, 1, 31, 31, None));
            });
            let mut groups = table.groups(&worker, &daemon);
            for look in 1..4 {
                assert!(groups.may_survive(&table), "{tables}, {look}");
            }
            // Another group of that session is left, for a later stop too.
            table.go(32, 32, 31);
            let mut later = table.groups(&worker, &daemon);
            assert!(groups.may_survive(&table) && later.may_survive(&table));
            assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
            assert_eq!(table.signaled(), []);
            table.remove(&[32]);
            assert_eq!(table.stop(&worker, &daemon), "terminated");
        }
        // Between two stops, also when the first one had no proof that 31 is the
        // job's, or found it in its second table alone.
        for (others, late) in [
            (&[][..], false),
            (&[SESSION, DAEMON, 40], false),
            (&[], true),
        ] {
            let (table, worker, daemon) = one_left();
            table.remove(others);
            if late {
                table.remove(&[31]);
                table.start(process(34, 1, 34, SESSION, None));
                table.before_table(2, |table| {
                    table.start(process(31, 1, 34, SESSION, None));
                });
            }
            assert!(table.groups(&worker, &daemon).may_survive(&table));
            table.remove(&[31, 34]);
            // A session of that number is another one's when its leader is.
            let mut stranger = process(31, 1, 31, 31, None);
            stranger.birth = 999;
            table.start(stranger);
            assert!(!table.groups(&worker, &daemon).may_survive(&table));
            table.remove(&[31]);
            table.start(process(32, 1, 31, 31, None));
            assert!(table.groups(&worker, &daemon).may_survive(&table));
        }
    }

    /// Each process starts the next one in a group of its own and ends, so that no
    /// identity can be bound.
    #[test]
    fn a_chain_of_groups_is_reported_until_it_ends() {
        fn next(pid: i32) -> impl FnOnce(&Table) + 'static {
            move |table| {
                table.remove(&[pid]);
                table.start(process(pid + 1, 1, pid + 1, SESSION, None));
                if pid < 900 {
                    table
                        .next_change
                        .replace(Some((1, Box::new(next(pid + 1)))));
                }
            }
        }
        let (table, worker, daemon) = one_left();
        table.remove(&[31]);
        table.start(process(60, 1, 60, SESSION, None));
        table.before_table(1, next(60));
        let reason = table.stop(&worker, &daemon);
        assert!(reason.starts_with("process-group-unverified:"), "{reason}");
        assert_eq!(table.signaled(), []);
        table.next_change.take();
        table.end(|process| process.row.pid >= 60);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
    }

    /// The TERM ends its parent, its one tie to the job, so the look that finds it
    /// in its second table records it (#9944).
    #[test]
    fn a_child_that_starts_during_a_look_is_recorded_by_it() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.before_table(2, |table| table.start(process(32, WRAPPER, 32, 32, None)));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[WORKER, WRAPPER, CLI]);
        let mut groups = table.groups(&worker, &daemon);
        let result = groups.confirm_absent(&table, None);
        assert_eq!(result.reason, "process-group-still-live:32");
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(32, Term), (32, Kill)]);
    }

    /// The table read just before the TERM shows it first, when the look before
    /// that had nobody new to record. A read of that table or of the one that
    /// proves the child may fail: then no TERM is sent before a look succeeds.
    #[test]
    fn a_child_that_starts_just_before_the_term_is_recorded_first() {
        for (failing, ends) in [
            (None, false),
            (Some(2), false),
            (Some(3), false),
            (Some(2), true),
            (Some(3), true),
        ] {
            let table = job(Some(0), Some(0));
            let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
            assert!(table.groups(&worker, &daemon).may_survive(&table));
            table.before_table(2, move |table| {
                table.start(process(32, WRAPPER, 32, 32, None));
                match failing {
                    Some(2) if ends => table.remove(&[WORKER]),
                    Some(_) if ends => table.before_table(1, |table| table.remove(&[WORKER])),
                    _ => {}
                }
            });
            table
                .failing_look
                .set(failing.map(|look| (look, Duration::ZERO)));
            let case = format!("{failing:?} {ends}");
            assert_eq!(table.stop(&worker, &daemon), "terminated", "{case}");
            assert!(table.row(32).is_none(), "{case}");
            assert!(table.failing_look.get().is_none());
            let signaled = table.signaled();
            assert_eq!(signaled[0], (WORKER, Term), "{case}");
            assert!(signaled.contains(&(32, Kill)), "{case}");
        }
    }

    /// After a failed read before the TERM a caller with little time left still
    /// has its TERM sent within it.
    #[test]
    fn a_failed_read_before_the_term_takes_no_time_past_the_callers() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.failing_look.set(Some((2, Duration::ZERO)));
        let left = Duration::from_millis(50);
        table.stop_within(&worker, &daemon, Some(left));
        assert_eq!(table.signals.borrow()[0], (WORKER, Term, 0));
        // Two reads that fail in a row leave no time for a third.
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.unreadable.set(true);
        let stopped = table.stop_within(&worker, &daemon, Some(left));
        assert_eq!(stopped, STOP_TIME_LIMIT);
        assert_eq!((table.now.get(), table.signaled()), (left, vec![]));
    }

    /// One that the third table shows first is the next look's to record. Till
    /// then it is known, and no absence.
    #[test]
    fn a_child_that_starts_as_a_look_ends_is_no_absence() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.before_table(2, |table| {
            table.start(process(32, WRAPPER, 32, 32, None));
            table.before_table(1, |table| {
                table.start(process(33, WRAPPER, 33, 33, None));
            });
        });
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[WORKER, WRAPPER, CLI, 32]);
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:33");
        assert_eq!(table.signaled(), []);
    }

    /// The first table alone ties 33 to the job: its parent is in a session that
    /// only another one's parent names.
    #[test]
    fn a_session_found_in_a_table_is_searched_in_the_same_one() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.start(process(31, WORKER, 31, 31, Some(0)));
        table.start(process(32, 1, 31, 31, None));
        table.start(process(33, 32, 33, 33, None));
        table.before_table(2, |table| table.remove(&[32]));
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[WORKER, WRAPPER, CLI, 31]);
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:33");
        assert_eq!(table.signaled(), []);
    }

    /// The first table finds 31 before it made a session, and 32, which it left
    /// there and which goes on to one of its own before the second table.
    #[test]
    fn a_session_that_somebody_of_a_table_may_have_made_is_searched_in_the_same_one() {
        let (table, worker, daemon) = one_left();
        table.start(process(32, 1, 31, 31, None));
        table.before_table(2, |table| {
            table.remove(&[31]);
            table.go(32, 32, 32);
        });
        let mut groups = table.groups(&worker, &daemon);
        assert!(groups.may_survive(&table) && groups.may_survive(&table));
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:32");
        assert_eq!(table.signaled(), []);
    }

    /// The number of a recorded process is a stranger's now, which leads a session.
    #[test]
    fn a_later_session_with_a_recorded_number_is_not_the_jobs() {
        let (table, worker, daemon) = one_left();
        assert!(table.groups(&worker, &daemon).may_survive(&table));
        table.remove(&[31]);
        let mut stranger = process(31, 1, 31, 31, None);
        stranger.birth = 999;
        table.start(stranger);
        table.start(process(33, 31, 33, 31, None));
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), []);

        // It got the number between the look and the capture.
        for sid in [31, 77] {
            let (table, worker, daemon) = one_left();
            let mut stranger = process(31, 1, sid, sid, None);
            stranger.birth = 999;
            table.replace.replace(Some((31, stranger)));
            assert_eq!(table.stop(&worker, &daemon), "terminated");
            assert_eq!(table.signaled(), []);
        }
    }

    /// The worker runs in a session that is not the daemon's.
    #[test]
    fn the_others_in_a_session_that_the_worker_joined_are_not_the_jobs() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WRAPPER, CLI]);
        table.go(WORKER, WORKER, 50);
        assert_eq!(table.stop(&worker, &daemon), "terminated");
        assert_eq!(table.signaled(), [(WORKER, Term)]);
        assert!(table.row(50).is_some());
    }

    /// The parent of a stranger ended, and a later process of the job has its PID.
    #[test]
    fn a_process_is_no_child_of_one_that_started_later() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.start(process(35, 31, 35, 35, None));
        let mut later = process(31, WRAPPER, 31, SESSION, Some(0));
        later.birth = 900;
        table.start(later);
        // It may be a child all the same, so it is reported.
        assert_eq!(table.stop(&worker, &daemon), "process-group-unverified:35");
        assert!(table.signaled().contains(&(31, Term)));
        assert!(table.signaled().iter().all(|(pgid, _)| *pgid != 35));
    }

    /// A signal to that group would end the daemon.
    #[test]
    fn a_process_in_the_supervisors_group_with_the_workers_pid_is_never_signaled() {
        let table = job(Some(0), Some(0));
        let (worker, daemon) = (table.identity(WORKER), table.identity(DAEMON));
        table.remove(&[WORKER, WRAPPER]);
        let mut later = process(WORKER, CLI, SESSION, SESSION, None);
        later.birth = 999;
        table.start(later);
        table.stop(&worker, &daemon);
        assert_eq!(table.signaled(), [(CLI, Term)]);
    }
}
