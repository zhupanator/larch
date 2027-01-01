//! The places of the child issues that are worked on at once, over all runs of a
//! user on a machine (#10674).
//!
//! Each run writes its own entries anew from what it sees at work, so nobody has
//! to remember giving a place back. Who gets a free one is decided here alone.

use crate::process_identity::RecordedProcessIdentity;
use serde::{Deserialize, Serialize};
use std::{cmp::Reverse, collections::BTreeSet, path::PathBuf};

/// For so many seconds a waiting issue keeps its turn without asking again.
/// Later a free place goes to the next one, so a run that stopped asking holds
/// up nobody.
pub const TURN_SECONDS: i64 = 60;

/// One child issue that an agent or a job works on, or that is ready for it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Work {
    /// Its name within its run.
    pub name: String,
    /// The directories that its jobs are registered by.
    pub jobs: Vec<PathBuf>,
    /// The run directory of an epic's step, whose records tell of its agents.
    pub run: Option<PathBuf>,
    /// Whether work on it began earlier.
    pub begun: bool,
    /// Whether an earlier session of its run may still work on it.
    pub left: bool,
}

/// Who asks: a run, by a name that its later sessions have too, and the process
/// that its agents run in, where that is known.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Asker {
    pub of: String,
    pub process: Option<RecordedProcessIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub asker: Asker,
    pub work: Work,
    /// The processes of the earlier sessions whose work may go on.
    pub earlier: Vec<RecordedProcessIdentity>,
    /// Whether it has a place. Else it waits for one.
    pub has: bool,
    /// Since when it has the place, or waits for it since the last turn of its run.
    pub since: i64,
    /// When its run last wrote it.
    pub seen: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Places {
    entries: Vec<Entry>,
}

impl Places {
    /// The entries that have a place.
    pub fn taken(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.has)
    }

    /// Take out each entry of `gone`, unless its run wrote it again since.
    pub fn drop_gone(&mut self, gone: &[Entry]) {
        self.entries.retain(|entry| !gone.contains(entry));
    }

    /// Write the entries of `asker` anew: each of `at_work` has a place, whatever
    /// the total, each of `wants` keeps the one it has or waits, and its others
    /// are gone. Then the free places of `total` are given away.
    pub fn renew(
        &mut self,
        asker: &Asker,
        (at_work, wants): (&[Work], &[Work]),
        total: usize,
        now: i64,
    ) {
        let (own, others): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|entry| entry.asker.of == asker.of);
        self.entries = others;
        let still_asks = |entry: &Entry| now - entry.seen < TURN_SECONDS;
        self.entries.retain(|entry| entry.has || still_asks(entry));
        let is_at_work = |work: &Work| at_work.iter().any(|one| one.name == work.name);
        let wants = wants.iter().filter(|work| !is_at_work(work));
        let all = at_work.iter().map(|work| (work, true));
        for (work, works) in all.chain(wants.map(|work| (work, false))) {
            let had = own.iter().find(|entry| entry.work.name == work.name);
            let has = works || had.is_some_and(|had| had.has);
            let known = had.filter(|_| work.left).into_iter();
            let known = known.flat_map(|had| had.earlier.iter().chain(&had.asker.process));
            let known = known.filter(|process| asker.process.as_ref() != Some(process));
            let kept = had.filter(|had| had.has == has);
            self.entries.push(Entry {
                asker: asker.clone(),
                work: work.clone(),
                earlier: known.cloned().collect(),
                has,
                since: kept.map_or(now, |had| had.since),
                seen: now,
            });
        }
        self.give(&asker.of, total, now);
    }

    /// Give the free places of `total` to the waiting entries of `of`. A place
    /// whose turn is another run's stays free until that one asks.
    fn give(&mut self, of: &str, total: usize, now: i64) {
        let mut free = total.saturating_sub(self.taken().count());
        let mut kept = BTreeSet::new();
        while free > 0 {
            let waiting = self.entries.iter().enumerate();
            let waiting = waiting.filter(|(at, entry)| !entry.has && !kept.contains(at));
            // Work under way first, then the run with the fewest places, then who
            // waited longest for a turn. Of two that asked in one second it is always the same one:
            // else each could leave the place to the other for good.
            let next = waiting.min_by_key(|(_, entry)| {
                let own = |(at, other): &(usize, &Entry)| {
                    other.asker.of == entry.asker.of && (other.has || kept.contains(at))
                };
                let places = self.entries.iter().enumerate().filter(own).count();
                (
                    Reverse(entry.work.begun),
                    places,
                    entry.since,
                    &entry.asker.of,
                )
            });
            let Some((at, _)) = next else {
                return;
            };
            if self.entries[at].asker.of == of {
                self.entries[at].has = true;
                // Its run had its turn, so its other issues wait anew.
                let own = self.entries.iter_mut().enumerate();
                own.filter(|(other, entry)| *other == at || !entry.has && entry.asker.of == of)
                    .for_each(|(_, entry)| entry.since = now);
            } else {
                kept.insert(at);
            }
            free -= 1;
        }
    }

    /// The names of `of` that have a place.
    #[must_use]
    pub fn names(&self, of: &str) -> BTreeSet<String> {
        let own = self.taken().filter(|entry| entry.asker.of == of);
        own.map(|entry| entry.work.name.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(name: &str, begun: bool) -> Work {
        Work {
            name: name.to_owned(),
            jobs: vec![PathBuf::from("/run").join(name)],
            run: None,
            begun,
            left: false,
        }
    }

    fn fresh(names: &[&str]) -> Vec<Work> {
        names.iter().map(|name| work(name, false)).collect()
    }

    fn of(name: &str) -> Asker {
        Asker {
            of: name.to_owned(),
            process: None,
        }
    }

    /// Ask for `run` at `now` with a total of 3: what has a place then.
    fn ask(places: &mut Places, run: &str, at_work: &[Work], wants: &[Work], now: i64) -> String {
        places.renew(&of(run), (at_work, wants), 3, now);
        places.names(run).into_iter().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_run_gets_no_more_than_the_total_and_keeps_what_it_has() {
        let mut places = Places::default();
        let all = fresh(&["a", "b", "c", "d"]);
        assert_eq!(ask(&mut places, "x", &[], &all, 0), "a b c");
        // Asked again before its work shows, each has the place it had.
        assert_eq!(ask(&mut places, "x", &all[..1], &all[1..], 1), "a b c");
        // What ends gives its place to the next one by itself.
        assert_eq!(ask(&mut places, "x", &all[1..3], &all[3..], 2), "b c d");
        assert_eq!(ask(&mut places, "x", &[], &[], 3), "");
        assert_eq!(places, Places::default());
    }

    #[test]
    fn work_that_is_seen_has_a_place_whatever_the_total() {
        let mut places = Places::default();
        ask(&mut places, "x", &fresh(&["a", "b", "c"]), &[], 0);
        let repair = fresh(&["repair"]);
        assert_eq!(ask(&mut places, "y", &repair, &fresh(&["d"]), 1), "repair");
        // Above the total one end frees no place.
        ask(&mut places, "x", &fresh(&["a", "b"]), &[], 2);
        assert_eq!(ask(&mut places, "y", &repair, &fresh(&["d"]), 3), "repair");
        ask(&mut places, "x", &fresh(&["a"]), &[], 4);
        assert_eq!(
            ask(&mut places, "y", &repair, &fresh(&["d"]), 5),
            "d repair"
        );
    }

    #[test]
    fn a_free_place_goes_to_work_under_way_and_then_to_the_run_with_the_fewest() {
        let mut places = Places::default();
        ask(
            &mut places,
            "x",
            &fresh(&["a", "b", "c"]),
            &fresh(&["d"]),
            0,
        );
        assert_eq!(ask(&mut places, "y", &[], &fresh(&["e"]), 1), "");
        assert_eq!(ask(&mut places, "z", &[], &[work("f", true)], 2), "");
        // The run that asked first has two places left, and gets none back.
        let left = fresh(&["a", "b"]);
        assert_eq!(ask(&mut places, "x", &left, &fresh(&["d"]), 3), "a b");
        assert_eq!(ask(&mut places, "y", &[], &fresh(&["e"]), 4), "");
        assert_eq!(ask(&mut places, "z", &[], &[work("f", true)], 5), "f");
        ask(&mut places, "x", &left[..1], &fresh(&["d"]), 6);
        assert_eq!(ask(&mut places, "y", &[], &fresh(&["e"]), 7), "e");
    }

    #[test]
    fn runs_that_asked_in_one_second_leave_the_place_to_each_other_only_once() {
        let mut places = Places::default();
        ask(&mut places, "w", &fresh(&["a", "b", "c"]), &[], 0);
        for run in ["x", "y", "z"] {
            assert_eq!(ask(&mut places, run, &[], &fresh(&["d", "e"]), 0), "");
        }
        ask(&mut places, "w", &[], &[], 1);
        for run in ["z", "y", "x"] {
            assert_eq!(ask(&mut places, run, &[], &fresh(&["d", "e"]), 1), "d");
        }
    }

    #[test]
    fn a_run_that_stopped_asking_holds_up_nobody() {
        let mut places = Places::default();
        ask(&mut places, "x", &fresh(&["a", "b", "c"]), &[], 0);
        ask(&mut places, "y", &[], &fresh(&["e"]), 1);
        let (left, next) = (fresh(&["a", "b"]), fresh(&["d"]));
        assert_eq!(ask(&mut places, "x", &left, &next, TURN_SECONDS), "a b");
        assert_eq!(
            ask(&mut places, "x", &left, &next, TURN_SECONDS + 1),
            "a b d"
        );
    }

    #[test]
    fn an_entry_that_was_written_again_is_not_gone() {
        let mut places = Places::default();
        ask(&mut places, "x", &fresh(&["a", "b"]), &[], 0);
        let gone: Vec<Entry> = places.taken().cloned().collect();
        ask(&mut places, "x", &fresh(&["a"]), &[], 1);
        places.drop_gone(&gone);
        assert_eq!(places.names("x").len(), 1);
        let gone: Vec<Entry> = places.taken().cloned().collect();
        places.drop_gone(&gone);
        assert_eq!(places, Places::default());
    }
}
