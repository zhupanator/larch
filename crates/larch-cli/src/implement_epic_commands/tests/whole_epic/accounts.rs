//! What has to hold at the end of every whole run of an epic: exit criteria 3 and
//! 4 of #10465, and that nothing outside was done twice.
#[cfg(test)]
mod accounts_tests {
    use super::super::whole_epic_tests::Whole;
    use crate::implement_epic_commands::ledger::{RUN_TSV, read_pairs};
    use larch_core::{
        implement_epic::{
            requests::{ACTION, counts},
            table::StepState,
        },
        read_optional_text,
    };
    use std::{collections::BTreeSet, fs, path::Path};

    /// What the forge is asked at most once for the same thing.
    const ONCE: [&str; 8] = [
        "add-child ",
        "close-change ",
        "close-epic ",
        "create-item ",
        "delete-branch ",
        "ready ",
        "squash ",
        "start-ci ",
    ];

    fn each_once(what: &str, all: &[String]) {
        let mut seen = BTreeSet::new();
        for one in all {
            assert!(seen.insert(one), "{what} twice: {one}");
        }
    }

    impl Whole {
        /// Check the closed epic.
        pub fn accounts(&self) {
            self.reviews_come_before_landings();
            self.models_are_woken_for_judgment();
            self.nothing_was_done_twice();
        }

        /// Exit criterion 3: who read what before it landed, and before the closing.
        fn reviews_come_before_landings(&self) {
            let log = self.plot.lock().expect("the plot").calls.clone();
            let is_read = |it: &String| it.starts_with("search ") || it.starts_with("check ");
            let table = self.host.run.table().expect("table");
            let mut unread = Vec::new();
            let landed = table.steps.iter().filter(|it| !it.mr.is_empty());
            for step in landed.filter(|it| it.state == StepState::Done) {
                let of = |duty: &str| {
                    let name = format!("{duty} {} ", step.name);
                    move |it: &String| (it.clone() + " ").starts_with(&name)
                };
                let at = log.iter().rposition(of("land")).expect("its landing");
                let (before, after) = log.split_at(at);
                assert!(before.iter().any(of("search")), "{} unread", step.name);
                // The epic's own review reads the merged result, a last repair included.
                let of_epic = |it: &&String| {
                    let place = it.split(' ').nth(1).unwrap_or_default();
                    is_read(it) && place.starts_with(|c: char| c == '@' || c.is_ascii_digit())
                };
                if !after.iter().any(|it| of_epic(&it)) {
                    unread.push(&step.name);
                }
                if let Some(repair) = before.iter().rposition(of("repair")) {
                    let is_checked = before[repair..].iter().any(of("check"));
                    assert!(
                        is_checked || self.plot.lock().expect("the plot").unchecked,
                        "nobody checked the last repair of {}",
                        step.name
                    );
                }
                // It has one owner, who gives its position when the claims are sorted.
                if let Some(asked) = log.iter().position(of("owner-position")) {
                    assert!(log[..asked].iter().any(of("sort")), "{log:?}");
                }
            }
            // A note that tells of a harm changes no code: its own review is enough.
            let notes = self.plot.lock().expect("the plot").notes;
            assert_eq!(unread.len(), notes, "{unread:?}");
        }

        /// Exit criterion 4, by the counts that the run itself keeps.
        fn models_are_woken_for_judgment(&self) {
            let run = &self.host.run;
            let of_loop = read_pairs(&run.dir.join(RUN_TSV)).remove("loop");
            let at = of_loop.map_or_else(|| run.dir.clone(), Into::into);
            let text = read_optional_text(&at.join("turns.tsv")).expect("read");
            let text = text.expect("the counts");
            let mut waits = 0;
            for line in text.lines() {
                let cells: Vec<&str> = line.split('\t').collect();
                let [_, of, what, name] = cells[..] else {
                    panic!("{line}");
                };
                match (of, what) {
                    (ACTION, "wait") => waits += 1,
                    // Before any work: the epic must hold its protocol.
                    ("session", "record") if name == "checkpoint" => {}
                    (ACTION, "confirm" | "start" | "wake" | "stop")
                    | ("session", "host" | "judgment" | "wait")
                    | ("owner" | "driver", "repair" | "position" | "judgment") => {}
                    _ => panic!("woken for {line}"),
                }
            }
            let records = text.lines().filter(|it| it.contains("\tsession\trecord\t"));
            assert!(records.count() <= 1, "{text}");
            // Each common wait was ended by a job or an agent: see `goes`.
            assert_eq!(waits, self.waits.get(), "{text}");
            let summary = fs::read_to_string(run.dir.join("summary.md")).expect("the summary");
            // It was written before the session's end was given, and counted.
            let (before, _) = text.trim_end().rsplit_once('\n').expect("two lines");
            for line in counts(before).expect("the counts") {
                assert!(summary.contains(&line), "no `{line}` in {summary}");
            }
            // An owner is started once, and nobody but owners and drivers is.
            let mut acts = self.acts.borrow().clone();
            acts.retain(|it| it.starts_with("start ") || it.starts_with("wake "));
            each_once("asked", &acts);
            let successors = self.plot.lock().expect("the plot").successors;
            let mut started: Vec<&str> = Vec::new();
            for act in acts.iter().filter_map(|it| it.strip_prefix("start ")) {
                started.push(act.rsplit_once('.').expect("a number").0);
            }
            let steps: BTreeSet<&&str> = started.iter().collect();
            assert_eq!(started.len(), steps.len() + successors, "{acts:?}");
        }

        /// No confirmed write to the forge was repeated, and no comment is there twice.
        fn nothing_was_done_twice(&self) {
            let state = self.host.looped.world.forge.state();
            let is_once = |it: &&String| ONCE.iter().any(|once| it.starts_with(once));
            let calls: Vec<String> = state.calls.iter().filter(is_once).cloned().collect();
            assert_ne!(calls.len(), 0);
            each_once("written", &calls);
            for issue in state.issues.values() {
                let texts: Vec<String> = issue.comments.iter().map(|it| it.body.clone()).collect();
                each_once("commented", &texts);
            }
            drop(state);
            let jobs = self.jobs.borrow().clone();
            each_once("the job ran", &jobs);
            assert!(Path::new(&self.host.dir()).is_dir());
        }
    }
}
