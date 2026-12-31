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
use std::collections::{BTreeMap, BTreeSet};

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

/// A process group. It never changes its session, so the same number in another
/// session is another group.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub pgid: i32,
    pub sid: i32,
}

impl Group {
    const fn of(row: &ProcessRow) -> Self {
        Self {
            pgid: row.pgid,
            sid: row.sid,
        }
    }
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
    /// This program runs for it, in a process group of its own.
    Running(Process),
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
    /// The groups beside its program's own that the looks found a process of
    /// the call in, for as long as one is left there.
    pub groups: BTreeSet<Group>,
}

impl Ticket {
    /// Whether a process of the call is left, as the last look found it.
    fn is_left(&self, ends: &impl Ends) -> bool {
        let program = match &self.stage {
            Stage::Running(program) => !ends.group_ended(program),
            Stage::Waiting | Stage::Placed | Stage::Starting => false,
        };
        program || !self.groups.is_empty()
    }

    /// Find the groups that the call has in `rows`, every process there is: those
    /// known, and those of every process that comes from the program or from one
    /// in them.
    fn look(&mut self, rows: &[ProcessRow], ends: &impl Ends) {
        let program = match &self.stage {
            Stage::Running(program) => Some(program),
            Stage::Waiting | Stage::Placed | Stage::Starting => None,
        };
        let root = program.filter(|it| !ends.ended(it)).map(|it| it.pid);
        let own = program.filter(|it| !ends.group_ended(it)).map(|it| it.pid);
        let mut found: BTreeSet<i32> = rows
            .iter()
            .filter(|row| {
                root == Some(row.pid)
                    || own == Some(row.pgid)
                    || self.groups.contains(&Group::of(row))
            })
            .map(|row| row.pid)
            .collect();
        loop {
            let before = found.len();
            for row in rows {
                // The parent may have ended, and its number be a later process's.
                let parent = |it: &&ProcessRow| it.pid == row.ppid && it.started <= row.started;
                if found.contains(&row.ppid) && rows.iter().any(|it| parent(&it)) {
                    found.insert(row.pid);
                }
            }
            if found.len() == before {
                break;
            }
        }
        self.groups = (rows.iter())
            .filter(|row| found.contains(&row.pid) && own != Some(row.pgid))
            .map(Group::of)
            .collect();
    }
    fn waits(&self) -> bool {
        self.stage == Stage::Waiting
    }
}

/// What is known of a process that a ticket names.
pub trait Ends {
    /// Whether `process` itself is proven to have ended.
    fn ended(&self, process: &Process) -> bool;
    /// Whether `process` and everything in its process group is.
    fn group_ended(&self, process: &Process) -> bool;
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
}

impl Queue {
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
            groups: BTreeSet::new(),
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

    /// Look for what the running calls started. A child that leaves its program's
    /// group is known as the call's only from a look while its parent runs.
    pub fn look(&mut self, ends: &impl Ends) {
        let runs =
            |it: &&mut Ticket| matches!(it.stage, Stage::Running(_)) || !it.groups.is_empty();
        let mut running = self.tickets.iter_mut().filter(runs).peekable();
        if running.peek().is_some()
            && let Some(rows) = ends.table()
        {
            running.for_each(|ticket| ticket.look(&rows, ends));
        }
    }

    /// Give ticket `number` back once its call returned or was given up. The
    /// place stays taken while a process of the call's program is left.
    pub fn give_back(&mut self, number: u64, ends: &impl Ends) {
        self.tickets.retain_mut(|ticket| {
            if ticket.number != number {
                return true;
            }
            ticket.launcher = None;
            ticket.is_left(ends)
        });
    }

    /// Take out the tickets whose launchers ended, but for each whose call may
    /// still run.
    pub fn reclaim(&mut self, ends: &impl Ends) {
        self.tickets.retain(|ticket| {
            let is_alone = ticket.launcher.as_ref().is_none_or(|it| ends.ended(it));
            !is_alone || ticket.stage == Stage::Starting || ticket.is_left(ends)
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
    use std::collections::BTreeSet;

    fn process(pid: i32) -> Process {
        Process {
            pid,
            birth: ProcessBirthIdentity::Darwin {
                seconds: 1,
                microseconds: 1,
            },
        }
    }

    /// The processes that ended, and those whose group did too.
    #[derive(Default)]
    struct Gone(BTreeSet<i32>, BTreeSet<i32>);

    impl Ends for Gone {
        fn ended(&self, process: &Process) -> bool {
            self.0.contains(&process.pid)
        }
        fn group_ended(&self, process: &Process) -> bool {
            self.1.contains(&process.pid)
        }
        fn table(&self) -> Option<Vec<ProcessRow>> {
            None
        }
    }

    /// A machine that has these processes alone.
    struct Table(Option<Vec<ProcessRow>>);

    impl Ends for Table {
        fn ended(&self, process: &Process) -> bool {
            (self.0.iter().flatten()).all(|row| row.pid != process.pid)
        }
        fn group_ended(&self, process: &Process) -> bool {
            (self.0.iter().flatten()).all(|row| row.pgid != process.pid)
        }
        fn table(&self) -> Option<Vec<ProcessRow>> {
            self.0.clone()
        }
    }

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
            queue.give_back(number, &Gone::default());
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
                        queue.give_back(1, &Gone::default());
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
        let ended = |pids: &[i32]| pids.iter().copied().collect::<BTreeSet<_>>();
        for (stage, gone, left) in [
            (Stage::Waiting, Gone(ended(&[1]), ended(&[])), 0),
            (Stage::Placed, Gone(ended(&[1]), ended(&[])), 0),
            (Stage::Starting, Gone(ended(&[1]), ended(&[])), 1),
            (Stage::Running(process(2)), Gone(ended(&[1]), ended(&[])), 1),
            // The program ended, and something it started did not.
            (
                Stage::Running(process(2)),
                Gone(ended(&[1, 2]), ended(&[])),
                1,
            ),
            (
                Stage::Running(process(2)),
                Gone(ended(&[1]), ended(&[2])),
                0,
            ),
            // While the launcher lives, the place is its own to give back.
            (
                Stage::Running(process(2)),
                Gone(ended(&[2]), ended(&[2])),
                1,
            ),
        ] {
            let mut queue = Queue::default();
            let number = join(&mut queue, "a", "call", false);
            if stage != Stage::Waiting {
                queue.give(1);
                queue.at(number, stage.clone()).expect("placed");
            }
            queue.reclaim(&gone);
            assert_eq!(queue.tickets.len(), left, "{stage:?}");
            let uncertain = queue.uncertain(&gone).count();
            assert_eq!(uncertain, usize::from(stage == Stage::Starting));
            queue.forget("another", &gone);
            assert_eq!(queue.tickets.len(), left, "{stage:?}");
            queue.forget("call", &gone);
            assert_eq!(queue.tickets.len(), left - uncertain, "{stage:?}");
        }
    }

    /// A launcher that gives its place back leaves it to what its program left.
    #[test]
    fn a_place_given_back_waits_for_the_programs_children() {
        let mut queue = Queue::default();
        let number = join(&mut queue, "a", "call", false);
        assert!(queue.at(number, Stage::Starting).is_err(), "no place yet");
        queue.give(1);
        queue
            .at(number, Stage::Running(process(2)))
            .expect("placed");
        queue.give_back(number, &Gone::default());
        queue.reclaim(&Gone::default());
        assert_eq!(placed(&queue), ["call"]);
        queue.reclaim(&Gone(BTreeSet::new(), BTreeSet::from([2])));
        assert_eq!(queue.tickets.len(), 0);
    }

    /// Whatever the program started in groups of their own keeps the place too,
    /// once a look saw it, and nothing else does.
    #[test]
    fn a_child_in_another_group_keeps_the_place() {
        let row = |pid, ppid, pgid, started| ProcessRow {
            pid,
            ppid,
            pgid,
            sid: 1,
            started,
        };
        let launcher = row(1, 0, 1, 1);
        // A stranger, and one whose parent had the program's number before.
        let others = [launcher, row(7, 0, 7, 1), row(8, 2, 8, 1)];
        let with = |more: &[ProcessRow]| Table(Some([&others[..], more].concat()));
        let program = [row(2, 1, 2, 2), row(3, 2, 3, 3)];
        for killed in [false, true] {
            let mut queue = Queue::default();
            let number = join(&mut queue, "a", "call", false);
            queue.give(1);
            (queue.at(number, Stage::Running(process(2)))).expect("placed");
            queue.look(&with(&program));
            // The program ended. Its child runs, and makes a group of its own.
            let left = with(&[row(3, 0, 3, 3), row(4, 3, 4, 4)]);
            queue.look(&left);
            if killed {
                queue.tickets[0].launcher = Some(process(9));
            } else {
                queue.give_back(number, &left);
            }
            for (table, there) in [
                (left, 1),
                (with(&[row(4, 0, 4, 4)]), 1),
                (Table(None), 1),
                // The same number in another session is no more the call's.
                (
                    with(&[ProcessRow {
                        sid: 5,
                        ..row(4, 0, 4, 5)
                    }]),
                    0,
                ),
            ] {
                queue.look(&table);
                queue.reclaim(&table);
                assert_eq!(queue.tickets.len(), there, "{killed} {:?}", table.0);
            }
        }
    }

    #[test]
    fn a_queue_reads_back_as_written() {
        let mut queue = Queue::default();
        let number = join(&mut queue, "a", "call", true);
        queue.give(1);
        queue
            .at(number, Stage::Running(process(2)))
            .expect("placed");
        join(&mut queue, "b", "other", false);
        let text = serde_json::to_string(&queue).expect("json");
        assert_eq!(serde_json::from_str::<Queue>(&text).expect("queue"), queue);
    }
}
