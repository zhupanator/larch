//! Who may call a reviewer's CLI next (#9552).
//!
//! Each CLI has a number of places for the whole run. A call waits here for one
//! before its clone is made and before anything of it is on record, so that the
//! wait costs it no attempt and none of its time. The children are served in
//! rotation. Some places serve positions, checks and judges first, and a search
//! may have one of them while none of those waits.
//!
//! A place whose launcher died is given back only when the call it was taken for
//! is proven to have ended.

use crate::{ProcessBirthIdentity, ProcessRow};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The places that serve positions, checks and judges first, of `places`. One
/// is always left to the searches.
const fn kept(places: usize) -> usize {
    let others = places.saturating_sub(1);
    if others < 2 { others } else { 2 }
}

/// A process that can't be taken for a later one of the same number.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub pid: i32,
    pub birth: ProcessBirthIdentity,
}

/// How far the holder of a ticket is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Stage {
    Waiting,
    /// It has a place, and started nothing yet.
    Placed,
    /// It starts a program. Whether that runs is not known.
    Starting,
    /// A program ran for it. What is left of it is in [`Ticket::work`].
    Running,
}

/// What tells a process from a later one of its number, and its group from a later
/// one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    /// As [`ProcessRow::started`] gives it.
    pub started: i64,
    /// Its session. A group never changes its own.
    pub sid: i32,
}

impl Seen {
    const fn of(row: &ProcessRow) -> Self {
        Self {
            started: row.started,
            sid: row.sid,
        }
    }
}

/// One call that waits for a place, or has one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    /// It is unique in its queue, and an earlier call has a lower one.
    pub number: u64,
    /// Whose call it is, for the rotation: a child's step or another review.
    pub child: String,
    /// The call, as a line names it.
    pub call: String,
    /// Whether it is a position, a check or a judge's.
    pub first: bool,
    /// The process that makes the call, `None` once it gave the call up.
    pub launcher: Option<Process>,
    pub stage: Stage,
    /// The processes of the call that the looks found, by their numbers. One that
    /// ended stays for as long as the group it led has a member.
    pub work: BTreeMap<i32, Seen>,
}

impl Ticket {
    /// Find the call's processes in `rows`, every process there is: those known,
    /// whatever group they went to, those in a group that one of them led, and
    /// whatever any of these started.
    fn look(&mut self, rows: &[ProcessRow]) {
        self.work.retain(|pid, seen| {
            // A number is given to no other process while its group has a member.
            let Some(now) = rows.iter().find(|row| row.pid == *pid) else {
                return rows.iter().any(|it| it.pgid == *pid && it.sid == seen.sid);
            };
            seen.sid = now.sid;
            seen.started == now.started
        });
        loop {
            let before = self.work.len();
            for row in rows {
                // The parent may have ended, and its number be a later process's.
                let parent = self.work.get(&row.ppid);
                let leader = self.work.get(&row.pgid);
                if parent.is_some_and(|it| it.started <= row.started)
                    || leader.is_some_and(|it| it.sid == row.sid)
                {
                    self.work.entry(row.pid).or_insert_with(|| Seen::of(row));
                }
            }
            if self.work.len() == before {
                return;
            }
        }
    }

    fn waits(&self) -> bool {
        self.stage == Stage::Waiting
    }
}

/// What is known of a process that a ticket names.
pub trait Ends {
    /// Whether `process` itself is proven to have ended.
    fn ended(&self, process: &Process) -> bool;
    /// Every process there is, `None` when they can't be read.
    fn table(&self) -> Option<Vec<ProcessRow>>;
}

/// The calls of one CLI.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Queue {
    /// The number of the newest ticket.
    newest: u64,
    /// How many places were given out.
    given: u64,
    /// Which of them each child had last.
    served: BTreeMap<String, u64>,
    tickets: Vec<Ticket>,
    /// The start of the machine that the tickets are from, where a process is told
    /// by the time since then.
    boot: Option<String>,
}

impl Queue {
    /// Take every ticket out when the machine was started anew since: nothing of
    /// theirs runs. `now` is a process that runs.
    pub fn booted(&mut self, now: &ProcessBirthIdentity) {
        if let ProcessBirthIdentity::Linux { boot_id, .. } = now
            && self.boot.as_ref() != Some(boot_id)
        {
            self.tickets.clear();
            self.boot = Some(boot_id.clone());
        }
    }

    /// Let a call of `child` wait: the number of its ticket.
    pub fn join(&mut self, child: &str, call: &str, first: bool, launcher: Process) -> u64 {
        self.newest += 1;
        self.tickets.push(Ticket {
            number: self.newest,
            child: child.to_owned(),
            call: call.to_owned(),
            first,
            launcher: Some(launcher),
            stage: Stage::Waiting,
            work: BTreeMap::new(),
        });
        self.newest
    }

    /// Give every free one of `places` to the calls that are due.
    pub fn give(&mut self, places: usize) {
        while let Some(at) = self.next(places) {
            self.given += 1;
            let ticket = &mut self.tickets[at];
            ticket.stage = Stage::Placed;
            self.served.insert(ticket.child.clone(), self.given);
        }
    }

    /// The waiting call that has the next place, while one is free.
    fn next(&self, places: usize) -> Option<usize> {
        let held = |first: bool| {
            let held = |ticket: &&Ticket| !ticket.waits() && ticket.first == first;
            self.tickets.iter().filter(held).count()
        };
        let (firsts, searches) = (held(true), held(false));
        if firsts + searches >= places {
            return None;
        }
        let first_waits = self.tickets.iter().any(|it| it.waits() && it.first);
        let is_due = |ticket: &Ticket| match (first_waits, ticket.first) {
            (true, false) => firsts >= kept(places) && searches < places - kept(places),
            _ => true,
        };
        (self.tickets.iter().enumerate())
            .filter(|(_, ticket)| ticket.waits() && is_due(ticket))
            .min_by_key(|(_, ticket)| {
                let served = self.served.get(&ticket.child).copied().unwrap_or(0);
                (served, ticket.number)
            })
            .map(|(at, _)| at)
    }

    /// The ticket `number`, `None` when it is given back.
    #[must_use]
    pub fn ticket(&self, number: u64) -> Option<&Ticket> {
        self.tickets.iter().find(|ticket| ticket.number == number)
    }

    /// Record how far the call of ticket `number` is.
    ///
    /// # Errors
    /// The ticket has no place.
    pub fn at(&mut self, number: u64, stage: Stage) -> Result<(), String> {
        let held = |ticket: &&mut Ticket| ticket.number == number && !ticket.waits();
        let ticket = self.tickets.iter_mut().find(held);
        let ticket = ticket.ok_or_else(|| format!("call {number} has no place"))?;
        ticket.stage = stage;
        Ok(())
    }

    /// Record that the program `pid` started for ticket `number`, which leads a
    /// process group of its own, and what `rows`, every process there is, tells of
    /// it. Without it there its start stays uncertain: its launcher tells the end.
    ///
    /// # Errors
    /// The ticket has no place.
    pub fn runs(&mut self, number: u64, pid: i32, rows: &[ProcessRow]) -> Result<(), String> {
        let Some(program) = rows.iter().find(|row| row.pid == pid) else {
            return Ok(());
        };
        self.at(number, Stage::Running)?;
        let held = self.tickets.iter_mut().filter(|it| it.number == number);
        held.for_each(|it| {
            it.work.insert(pid, Seen::of(program));
            it.look(rows);
        });
        Ok(())
    }

    /// Look for what the running calls started. A child is known as the call's from
    /// a look while its parent runs, or while it is in a group of the call's.
    pub fn look(&mut self, ends: &impl Ends) {
        let runs = |it: &&mut Ticket| !it.work.is_empty();
        let mut running = self.tickets.iter_mut().filter(runs).peekable();
        if running.peek().is_some()
            && let Some(rows) = ends.table()
        {
            running.for_each(|ticket| ticket.look(&rows));
        }
    }

    /// Give ticket `number` back once its call returned or was given up. The
    /// place stays taken while a process of the call is left, by the last look.
    pub fn give_back(&mut self, number: u64) {
        self.tickets.retain_mut(|ticket| {
            if ticket.number != number {
                return true;
            }
            ticket.launcher = None;
            if ticket.stage == Stage::Starting {
                // Its launcher returned, so no start is uncertain any more.
                ticket.stage = Stage::Running;
            }
            !ticket.work.is_empty()
        });
    }

    /// Take out the tickets whose launchers ended, but for each whose call may
    /// still run.
    pub fn reclaim(&mut self, ends: &impl Ends) {
        self.tickets.retain(|ticket| {
            let is_alone = ticket.launcher.as_ref().is_none_or(|it| ends.ended(it));
            !is_alone || ticket.stage == Stage::Starting || !ticket.work.is_empty()
        });
    }

    /// The tickets whose launchers ended before it was known whether their
    /// program ran. Only the owner of the call gives them back, by [`Self::forget`].
    pub fn uncertain<'a>(&'a self, ends: &'a impl Ends) -> impl Iterator<Item = &'a Ticket> {
        self.tickets.iter().filter(|ticket| {
            ticket.stage == Stage::Starting
                && ticket.launcher.as_ref().is_none_or(|it| ends.ended(it))
        })
    }

    /// Give back the place of `call`, whose launcher ended, once its owner
    /// counts that launch as lost.
    pub fn forget(&mut self, call: &str, ends: &impl Ends) {
        let lost: Vec<u64> = (self.uncertain(ends))
            .filter(|ticket| ticket.call == call)
            .map(|ticket| ticket.number)
            .collect();
        self.tickets.retain(|ticket| !lost.contains(&ticket.number));
    }
}

#[cfg(test)]
mod reviewer_admission_tests {
    use super::{Ends, Process, Queue, Stage};
    use crate::{ProcessBirthIdentity, ProcessRow};

    fn process(pid: i32) -> Process {
        Process {
            pid,
            birth: ProcessBirthIdentity::Darwin {
                seconds: 1,
                microseconds: 1,
            },
        }
    }

    /// A machine that has these processes alone, or that can't be read.
    struct Table(Option<Vec<ProcessRow>>);

    impl Ends for Table {
        fn ended(&self, process: &Process) -> bool {
            let rows = self.0.as_ref();
            rows.is_some_and(|rows| rows.iter().all(|row| row.pid != process.pid))
        }
        fn table(&self) -> Option<Vec<ProcessRow>> {
            self.0.clone()
        }
    }

    const fn row(pid: i32, parent: i32, group: i32, started: i64) -> ProcessRow {
        ProcessRow {
            pid,
            ppid: parent,
            pgid: group,
            sid: 1,
            started,
        }
    }

    /// The launcher, and the program that it starts.
    const LAUNCHER: ProcessRow = row(1, 0, 1, 1);
    const PROGRAM: ProcessRow = row(2, 1, 2, 2);

    fn placed(queue: &Queue) -> Vec<&str> {
        let placed = queue.tickets.iter().filter(|it| !it.waits());
        placed.map(|it| it.call.as_str()).collect()
    }

    fn join(queue: &mut Queue, child: &str, call: &str, first: bool) -> u64 {
        queue.join(child, call, first, process(1))
    }

    /// Acceptance 2: two places and three children with two calls each.
    #[test]
    fn each_child_has_its_first_call_before_any_has_its_second() {
        let mut queue = Queue::default();
        for child in ["a", "b", "c"] {
            for call in ["1", "2"] {
                join(&mut queue, child, &format!("{child}{call}"), false);
            }
        }
        let mut order = Vec::new();
        for _ in 0..6 {
            queue.give(2);
            assert!(placed(&queue).len() <= 2);
            let oldest = queue.tickets.iter().filter(|it| !it.waits());
            let given = oldest.map(|it| (queue.served[&it.child], it.number, it.call.clone()));
            let (_, number, call) = given.min().expect("a place is taken");
            order.push(call);
            queue.give_back(number);
        }
        assert_eq!(order, ["a1", "b1", "c1", "a2", "b2", "c2"]);
        assert_eq!(queue.tickets.len(), 0);
    }

    /// Acceptance 8: a judge has a kept place at once, or the next one that is
    /// given back when it was lent.
    #[test]
    fn a_judge_has_a_kept_place_or_the_next_lent_one() {
        for searches in [8, 10] {
            let mut queue = Queue::default();
            for at in 0..12 {
                let child = format!("s{at}");
                if at == searches {
                    queue.give(10);
                    assert_eq!(placed(&queue).len(), searches);
                    let judge = join(&mut queue, "s1", "judge", true);
                    queue.give(10);
                    if searches == 10 {
                        assert_eq!(placed(&queue).len(), 10);
                        join(&mut queue, "new", "new", false);
                        queue.give_back(1);
                        queue.give(10);
                    }
                    let judge = queue.ticket(judge).expect("ticket");
                    assert_eq!(judge.stage, Stage::Placed, "{searches} searches");
                }
                join(&mut queue, &child, &child, false);
            }
            queue.give(10);
            assert_eq!(placed(&queue).len(), 10);
        }
    }

    /// The kept places are served first, not the others: with two judges at work
    /// a search whose turn it is goes before a third.
    #[test]
    fn judges_leave_the_other_places_to_the_rotation() {
        let mut queue = Queue::default();
        for call in ["j1", "j2"] {
            join(&mut queue, "a", call, true);
        }
        queue.give(4);
        join(&mut queue, "a", "j3", true);
        for call in ["s1", "s2", "s3"] {
            join(&mut queue, "b", call, false);
        }
        queue.give(3);
        assert_eq!(placed(&queue), ["j1", "j2", "s1"]);
        queue.give(4);
        assert_eq!(placed(&queue), ["j1", "j2", "j3", "s1"]);
    }

    /// Acceptance 3: the place of a dead launcher is taken while its program or
    /// a child of that runs, or while nobody knows whether it does.
    #[test]
    fn a_place_is_reclaimed_once_its_call_is_proven_ended() {
        for (stage, rows, left) in [
            (Stage::Waiting, Some(vec![]), 0),
            (Stage::Placed, Some(vec![]), 0),
            (Stage::Starting, Some(vec![]), 1),
            (Stage::Running, Some(vec![PROGRAM]), 1),
            // The program ended, and something it started did not.
            (Stage::Running, Some(vec![row(3, 0, 2, 3)]), 1),
            // Nobody can tell.
            (Stage::Running, None, 1),
            (Stage::Running, Some(vec![]), 0),
            // Its number is another's now.
            (Stage::Running, Some(vec![row(2, 0, 2, 9)]), 0),
            // While the launcher lives, the place is its own to give back.
            (Stage::Running, Some(vec![LAUNCHER]), 1),
        ] {
            let table = Table(rows);
            let mut queue = Queue::default();
            let number = join(&mut queue, "a", "call", false);
            if stage != Stage::Waiting {
                queue.give(1);
                queue.at(number, stage.clone()).expect("placed");
            }
            if stage == Stage::Running {
                queue.runs(number, 2, &[PROGRAM]).expect("placed");
            }
            queue.look(&table);
            queue.reclaim(&table);
            assert_eq!(queue.tickets.len(), left, "{stage:?} {:?}", table.0);
            let uncertain = queue.uncertain(&table).count();
            assert_eq!(uncertain, usize::from(stage == Stage::Starting));
            queue.forget("another", &table);
            assert_eq!(queue.tickets.len(), left, "{stage:?}");
            queue.forget("call", &table);
            assert_eq!(queue.tickets.len(), left - uncertain, "{stage:?}");
        }
    }

    /// A launcher that gives its place back leaves it to what its program left.
    #[test]
    fn a_place_given_back_waits_for_the_programs_children() {
        let mut queue = Queue::default();
        let number = join(&mut queue, "a", "call", false);
        assert!(queue.runs(number, 2, &[PROGRAM]).is_err(), "no place yet");
        queue.give(1);
        queue.runs(number, 2, &[PROGRAM]).expect("placed");
        // Another program that nobody saw run.
        queue.at(number, Stage::Starting).expect("placed");
        queue.give_back(number);
        for (rows, left) in [(vec![LAUNCHER, row(3, 0, 2, 3)], 1), (vec![LAUNCHER], 0)] {
            let table = Table(Some(rows));
            queue.look(&table);
            queue.reclaim(&table);
            assert_eq!(placed(&queue).len(), left);
        }
    }

    /// Whatever the program started keeps the place too, once a look saw it and
    /// wherever it goes then, and nothing else does.
    #[test]
    fn a_child_in_another_group_keeps_the_place() {
        // The launcher, a stranger, and one whose parent had the program's number
        // before.
        let others = [LAUNCHER, row(7, 0, 7, 1), row(8, 2, 8, 1)];
        let with = |more: &[ProcessRow]| Table(Some([&others[..], more].concat()));
        // The program ends after each first look.
        let program = PROGRAM;
        let mut cases = vec![
            // The child has a group of its own, and starts one with another.
            vec![
                vec![program, row(3, 2, 3, 3)],
                vec![row(3, 0, 3, 3), row(4, 3, 4, 4)],
                vec![row(4, 0, 4, 4)],
                vec![],
            ],
            // It leaves the program's group only when it has lost its parent.
            vec![
                vec![program, row(3, 2, 2, 3)],
                vec![row(3, 0, 2, 3)],
                vec![row(3, 0, 3, 3)],
                vec![],
            ],
        ];
        // It ends before what it left in its group.
        cases.push(vec![
            vec![program, row(3, 2, 3, 3)],
            vec![row(4, 0, 3, 4)],
            vec![],
        ]);
        // It goes to a stranger's group, which stays.
        cases.push(vec![
            vec![program, row(3, 2, 7, 3)],
            vec![row(3, 0, 7, 3)],
            vec![],
        ]);
        // Its number is another's later.
        cases.push(vec![vec![program, row(3, 2, 3, 3)], vec![row(3, 0, 3, 9)]]);
        // So is its group's, in another session.
        let stranger = ProcessRow {
            sid: 5,
            ..row(4, 0, 3, 9)
        };
        cases.push(vec![vec![program, row(3, 2, 3, 3)], vec![stranger]]);
        for looks in &cases {
            for killed in [false, true] {
                let mut queue = Queue::default();
                let number = join(&mut queue, "a", "call", false);
                queue.give(1);
                // What the first look saw is known from the start alone.
                let first = with(&looks[0]).0.expect("rows");
                queue.runs(number, 2, &first).expect("placed");
                for (at, rows) in looks.iter().enumerate() {
                    let table = with(rows);
                    // One that can't be read in between proves nothing.
                    for table in [&Table(None), &table].iter().take(at + 1) {
                        queue.look(*table);
                        queue.reclaim(*table);
                    }
                    if at == 0 && killed {
                        queue.tickets[0].launcher = Some(process(9));
                    } else if at == 0 {
                        queue.give_back(number);
                    }
                    let left = usize::from(at + 1 < looks.len());
                    assert_eq!(queue.tickets.len(), left, "{killed} {rows:?}");
                }
            }
        }
    }

    /// Linux tells a process by the time since the machine's start, so nothing of
    /// another start is compared.
    #[test]
    fn no_ticket_outlives_the_machines_start() {
        let from = |boot_id: &str| ProcessBirthIdentity::Linux {
            boot_id: boot_id.to_owned(),
            start_ticks: 1,
        };
        let mut queue = Queue::default();
        queue.booted(&from("a"));
        let number = join(&mut queue, "a", "call", false);
        queue.give(1);
        queue.runs(number, 2, &[PROGRAM]).expect("placed");
        for (boot, left) in [("a", 1), ("b", 0)] {
            queue.booted(&from(boot));
            queue.booted(&process(1).birth);
            assert_eq!(queue.tickets.len(), left, "{boot}");
        }
    }

    #[test]
    fn a_queue_reads_back_as_written() {
        let mut queue = Queue::default();
        let number = join(&mut queue, "a", "call", true);
        queue.give(1);
        queue.runs(number, 2, &[PROGRAM]).expect("placed");
        join(&mut queue, "b", "other", false);
        let text = serde_json::to_string(&queue).expect("json");
        assert_eq!(serde_json::from_str::<Queue>(&text).expect("queue"), queue);
    }
}
