//! What has to hold at the end of every whole run of an epic: exit criteria 3 and
//! 4 of #10465, and that nothing outside was done twice.
#[cfg(test)]
mod accounts_tests {
    use super::super::whole_epic_tests::Whole;
    use crate::implement_epic_commands::ledger::{RUN_TSV, read_pairs};
    use larch_core::{
        implement_epic::{
            forge::Comment,
            requests::{ACTION, counts},
            table::StepState,
        },
        read_optional_text,
    };
    use larch_test_support::FakeIssue;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
    };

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

    /// The line of a child's text that names the findings it repairs.
    const REPAIRS: &str = "<!-- implement-epic:repairs ";

    fn each_once(what: &str, all: &[String]) {
        let mut seen = BTreeSet::new();
        for one in all {
            assert!(seen.insert(one), "{what} twice: {one}");
        }
    }

    fn body(comment: &Comment) -> String {
        comment.body.clone()
    }

    /// What tells one confirmed write from another. A new thing gets a new number each
    /// time, so a repair is known by the findings that its text names, and any other by
    /// its project and title. What merges a merged PR again is
    /// a repetition however it is called; an attempt before the merge is none.
    fn written(calls: &[String], issues: &BTreeMap<String, FakeIssue>) -> Vec<String> {
        let mut all = Vec::new();
        let mut merged = BTreeSet::new();
        for call in calls {
            let mut words = call.splitn(3, ' ');
            let (what, on) = (words.next().unwrap_or_default(), words.next());
            let (on, rest) = (on.unwrap_or_default(), words.next().unwrap_or_default());
            match what {
                "create-issue" | "create-change" => {
                    let project = on.split(['#', '!']).next().unwrap_or_default();
                    let text = issues.get(on).map_or("", |it| &it.body);
                    let repairs = text.lines().rfind(|it| it.starts_with(REPAIRS));
                    let which = repairs.unwrap_or(rest);
                    all.push(format!("{what} {project} {which}"));
                }
                "merge" => {
                    merged.insert(on);
                    all.push(format!("merge {on}"));
                }
                "enqueue" | "lift" if merged.contains(on) => all.push(format!("merge {on}")),
                _ if ONCE.iter().any(|once| call.starts_with(once)) => all.push(call.clone()),
                _ => {}
            }
        }
        all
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
            assert_eq!(unread, Vec::<&String>::new(), "{log:#?}");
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
            let calls = written(&state.calls, &state.issues);
            let issues = state.issues.values().map(|it| &it.comments);
            let all = issues.chain(state.changes.values().map(|it| &it.comments));
            let texts = |it: &Vec<_>| it.iter().map(body).collect::<Vec<String>>();
            let comments: Vec<Vec<String>> = all.map(texts).collect();
            drop(state);
            assert_ne!(calls.len(), 0);
            each_once("written", &calls);
            for texts in comments {
                each_once("commented", &texts);
            }
            let jobs = self.jobs.borrow().clone();
            each_once("the job ran", &jobs);
            assert!(Path::new(&self.host.dir()).is_dir());
        }

        /// Each write that is made once more is seen: the closed epic, spoiled so.
        pub fn repetitions_are_seen(&self) {
            let is_seen = |what: &str| {
                let checked = catch_unwind(AssertUnwindSafe(|| self.nothing_was_done_twice()));
                assert!(checked.is_err(), "{what} twice, and nobody saw it");
            };
            let forge = &self.host.looped.world.forge;
            let calls = forge.state().calls.clone();
            let merge = calls.iter().find(|it| it.starts_with("merge "));
            let merge = merge.expect("a merge").clone();
            let pr = merge.split(' ').nth(1).expect("its PR").to_owned();
            let project = pr.split(['#', '!']).next().expect("its project");
            let made = |number: u32| format!("create-issue {project}#{number} Lost order");
            for more in [
                vec![merge],
                vec![format!("enqueue {pr}")],
                vec![format!("lift {pr}")],
                vec![made(901), made(902)],
            ] {
                forge.state().calls.extend(more.clone());
                is_seen(&more[0]);
                forge.state().calls.clone_from(&calls);
            }
            // One repair filed twice under other titles, and two of one title.
            let text = |finding: &str| format!("Lost.\n\n{REPAIRS}{finding} in {project}#1 -->\n");
            let more = [made(901), made(902) + " again"];
            let file = |second: &str| {
                for (number, finding) in [(901, "C1-R1-F1"), (902, second)] {
                    let name = format!("{project}#{number}");
                    forge.add_issue(&name, "Lost order", &text(finding));
                }
            };
            forge.state().calls.extend(more);
            file("C1-R1-F1");
            is_seen("a repair");
            forge.state().calls.clone_from(&calls);
            forge.state().calls.extend([made(901), made(902)]);
            file("C1-V-F1");
            self.nothing_was_done_twice();
            forge
                .state()
                .issues
                .retain(|_, it| it.title != "Lost order");
            // An attempt that came before the merge, and two repairs, are no repetition.
            let mut other = calls.clone();
            other.insert(0, format!("enqueue {pr}"));
            other.extend([made(901), made(902) + " again"]);
            forge.state().calls = other;
            self.nothing_was_done_twice();
            forge.state().calls = calls;
            let mut state = forge.state();
            let comments = &mut state.changes.get_mut(&pr).expect("the PR").comments;
            let one = comments.first().expect("a comment").clone();
            comments.push(one);
            drop(state);
            is_seen("a comment on a PR");
            let mut state = forge.state();
            state.changes.get_mut(&pr).expect("the PR").comments.pop();
            drop(state);
        }
    }
}
