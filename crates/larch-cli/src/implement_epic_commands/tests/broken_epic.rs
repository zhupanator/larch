//! Whole epics of protocol 3 (#9576) that don't go smoothly: sessions that break off
//! in each phase, two sessions at once, reviewers that are away, the tripwire, the
//! limit of children, a person's doings and a target branch that moves. They run by
//! the harness of [`super::whole_epic`].
#[cfg(test)]
mod broken_epic_tests {
    use super::super::{
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, verb},
        whole_epic::whole_epic_tests::{Plot, Whole, found},
        whole_run::panel::Call,
    };
    use crate::{
        implement_epic_commands::{
            Run,
            binding::{Pace, set_test_pace},
            epic_snapshot::{self, of_cycle},
            handles::expand,
            ledger::LEDGER,
            progress,
        },
        review_engine_commands::{
            driving::CONVERSATION,
            keeping::{Keeper, REVIEWS},
        },
    };
    use larch_core::{
        implement_epic::{
            forge::{Closer, ForgeKind},
            phases::Phase,
        },
        review_engine::subject::{Digest, Unit},
    };
    use larch_test_support::{CallHook, git};
    use std::{
        cell::Cell,
        ffi::OsString,
        fs,
        mem::replace,
        path::{Path, PathBuf},
        rc::Rc,
    };

    /// What the review of the epic, its repair and the check of it take, once each.
    const REPAIRED: [(&str, usize); 6] = [
        ("search 1-1 ", 7),
        ("sort 1-1 ", 1),
        ("position 1-1 ", 4),
        ("search b", 2),
        ("land b", 1),
        ("check @repairs-1 ", 2),
    ];

    /// An epic of one child, with a finding in each review that `finds` names.
    fn one(kind: ForgeKind, finds: &[&'static str]) -> Whole {
        let find = |at: &&'static str| found(at, "An order is lost", "lib/s1.ex:1");
        let plot = Plot {
            finds: finds.iter().map(find).collect(),
            ..Plot::default()
        };
        Whole::answered("broken_epic", kind, &[("s1", names(kind).app, "")], plot)
    }

    /// Whether `shown` is `pattern`, where a `*` stands for the number of a repair's issue
    /// or of a job.
    fn is_like(pattern: &str, shown: &str) -> bool {
        pattern
            .split_once('*')
            .map_or(pattern == shown, |(start, end)| {
                shown.starts_with(start) && shown.ends_with(end)
            })
    }

    impl Whole {
        /// Go on until `place`: `action <kind> <name>`, or a job, before it runs or
        /// `after` it, as [`is_like`] knows it.
        fn stops_at(&self, place: &'static str) -> Vec<String> {
            let is_there = Rc::new(Cell::new(false));
            let seen = is_there.clone();
            *self.halts.borrow_mut() = Box::new(move |at| {
                let is_it = is_like(place, at);
                seen.set(seen.get() || is_it);
                is_it
            });
            let lines = self.goes();
            *self.halts.borrow_mut() = Box::new(|_| false);
            assert!(is_there.get(), "never at {place}: {lines:?}");
            lines
        }

        /// The session has ended, and what it started with it: the lines of the loop.
        fn ends(&self) -> Vec<String> {
            let n = self.host.run.session().0;
            for (name, _) in self.host.live_jobs() {
                self.host.lose_job(&name);
            }
            self.host.agent_of(n, &format!("s{n}"), Says::Ended);
            self.host.looped.end()
        }

        /// The next session of the loop has the epic, with nothing but what the epic and
        /// the machine's files say.
        fn follows(&mut self) {
            let n = self.host.run.session().0;
            (self.host.run, self.handle) = Host::handed(&self.host.looped, n + 1, None);
        }

        /// Another session goes on, by its run and handle: those of the one that did.
        pub fn in_session(&mut self, (run, handle): (Run, String)) -> (Run, String) {
            let run = replace(&mut self.host.run, run);
            (run, replace(&mut self.handle, handle))
        }

        /// The session breaks off without a word, and the next one takes the epic over.
        pub fn takes_over(&mut self) {
            let ended = self.ends();
            assert!(ended[0].contains("\tbroken\t"), "{ended:?}");
            self.follows();
        }

        /// The epic goes to its closing.
        fn goes_to_its_end(&self) {
            let lines = self.goes();
            assert_eq!(lines[0], "action end phase-done", "{lines:?}");
            self.finishes();
        }

        /// Each of `what` was done so many times.
        fn did(&self, what: &[(&str, usize)]) {
            let calls = self.plot.lock().expect("the plot").calls.clone();
            for (what, times) in what {
                let of = calls.iter().filter(|it| it.starts_with(what));
                assert_eq!(of.count(), *times, "{what}: {calls:#?}");
            }
        }
    }

    /// The session breaks off after each of these places: its job ran, or its agent did
    /// its work, and no session has heard of it.
    fn broken_off(kind: ForgeKind, finds: &[&'static str], places: &[&'static str]) -> Whole {
        let mut whole = one(kind, finds);
        for place in places {
            let lines = whole.stops_at(place);
            if let Some(name) = lines[0].strip_prefix("action start ") {
                whole.acts.borrow_mut().push(format!("start {name}"));
                let next = whole.agent(name, &lines);
                assert_eq!(next[0], "action wait -");
                whole.waits.set(whole.waits.get() + 1);
            }
            whole.takes_over();
        }
        // The epic is closed, and the answer to that is lost: it is asked again.
        whole.stops_at("action end phase-done");
        let summary = whole.host.run.dir.join("summary.md");
        fs::write(summary, "All of it works.\n").expect("text");
        whole.by_the_text("finish --handle <handle> --file <run>/summary.md", &[]);
        whole.closes_as("already-closed");
        whole.accounts();
        whole
    }

    #[test]
    fn sessions_that_break_off_in_each_phase_repeat_nothing_on_github() {
        let whole = broken_off(
            ForgeKind::GitHub,
            &["s1"],
            &[
                "after s1:advance-1",
                "after s1:land-1",
                "after @cycle-1:epic-snapshot-1",
                "after @cycle-1:grand-review-1",
                "after @cycle-1:grand-resolve-1",
            ],
        );
        whole.did(&[
            ("search s1 ", 2),
            ("sort s1 ", 1),
            ("owner-position s1", 1),
            ("position s1 ", 1),
            ("repair s1", 1),
            ("check s1 ", 1),
            ("land ", 1),
            ("search 1-1 ", 7),
        ]);
    }

    #[test]
    fn sessions_that_break_off_in_each_phase_repeat_nothing_on_gitlab() {
        let whole = broken_off(
            ForgeKind::GitLab,
            &["1-1"],
            &[
                "after s1:advance-1",
                "after @cycle-1:grand-review-3",
                "action start b*.1",
                "after b*:land-1",
                "after @cycle-1:grand-check-1",
            ],
        );
        whole.did(&[("search s1 ", 2), ("land s1", 1)]);
        whole.did(&REPAIRED);
    }

    /// The agent described `described` of the session with the transcript `of` has cost
    /// so many dollars.
    fn costs(of: &Path, described: &str, dollars: u64) {
        let files = fs::read_dir(of.with_extension("").join("subagents")).expect("agents");
        let mut files = files.map(|it| it.expect("one").path());
        let meta = files.find(|it| {
            it.to_string_lossy().ends_with(".meta.json") && {
                let text = fs::read_to_string(it).expect("meta");
                let meta: serde_json::Value = serde_json::from_str(&text).expect("meta");
                is_like(described, meta["description"].as_str().unwrap_or_default())
            }
        });
        let meta = meta.expect("the agent").display().to_string();
        let file = meta.replace(".meta.json", ".jsonl");
        let row = serde_json::json!({
            "type": "assistant",
            "timestamp": jiff::Timestamp::now().to_string(),
            "message": {
                "id": format!("m-{dollars}"),
                "model": "claude-opus-5-6",
                "content": [],
                "usage": {"input_tokens": 0, "output_tokens": dollars * 50_000},
            },
        });
        let text = fs::read_to_string(&file).expect("the transcript");
        fs::write(&file, format!("{text}{row}\n")).expect("the transcript");
    }

    impl Whole {
        /// The job at `place` runs, and holds what it can't begin any more: the session
        /// ends as `end`, and the next one has the epic. It gives why.
        fn stops(&mut self, end: &str) -> String {
            let lines = self.goes();
            assert_eq!(lines[0], format!("action end {end}"), "{lines:?}");
            let ended = self.ends();
            assert!(!ended[0].contains("\tbroken\t"), "{ended:?}");
            self.follows();
            lines[1].clone()
        }

        /// How many PRs have landed.
        fn landed(&self) -> usize {
            let calls = self.plot.lock().expect("the plot").calls.clone();
            calls.iter().filter(|it| it.starts_with("land ")).count()
        }

        /// At `place` the cost of `described` trips the run, whose session ends. The
        /// next one gets another limit.
        fn trips(&mut self, place: &'static str, described: &str, dollars: u64) {
            self.stops_at(place);
            let landed = self.landed();
            costs(&self.host.looped.transcript, described, dollars);
            let why = self.stops("tripwire");
            assert!(why.ends_with(&format!(" {dollars}.00")), "{why}");
            assert_eq!(self.landed(), landed);
            let epic = self.host.looped.epic;
            assert!(self.host.looped.world.forge.state().issues[epic].open);
            let (run, set) = (self.host.dir(), (dollars + 50).to_string());
            verb(&["tripwire", "--run", &run, "--set", &set]).expect("another limit");
        }

        /// At `place` the session begins to wind down.
        fn winds_down(&mut self, place: &'static str) {
            self.stops_at(place);
            let since = "2026-12-31T00:00:00Z\t1\n";
            self.host.run.write("draining", since).expect("the mark");
            self.stops("wind-down");
        }
    }

    /// The tripwire in the first three phases, and a wind-down: the next session goes on where the last
    /// one stopped, and isn't told to put the stop right.
    #[test]
    fn a_stop_in_each_phase_is_gone_on_with() {
        let mut whole = one(ForgeKind::GitHub, &["1-1"]);
        whole.trips("s1:advance-1", "s1 own", 150);
        whole.winds_down("s1:advance-*");
        whole.trips("@cycle-1:grand-review-2", "grand 1", 250);
        whole.trips("b*:advance-1", "b* own", 350);
        whole.goes_to_its_end();
        whole.did(&[("search s1 ", 2), ("land s1", 1)]);
        whole.did(&REPAIRED);
    }

    /// The tripwire in the resolution, and in the closing, where a late child is still at
    /// work: the epic stays open until the operator allows more.
    #[test]
    fn a_trip_in_the_last_phases_leaves_them_to_the_next_session() {
        let is_in = |whole: &Whole, phase: Phase| {
            let at = progress::of_run(&whole.host.run).expect("read");
            assert_eq!(at.expect("a phase").position.phase, phase);
        };
        let mut whole = one(ForgeKind::GitHub, &[]);
        whole.trips("@cycle-1:grand-resolve-1", "grand 1", 150);
        is_in(&whole, Phase::Resolution);
        whole.stops_at("action end phase-done");
        let late = format!("{}#90", names(whole.kind).app);
        let forge = whole.host.looped.world.forge.clone();
        forge.add_issue(&late, "late", "A leaf.\n\n## Acceptance\n\n1. All of it.\n");
        let parent = Some(whole.host.looped.epic.to_owned());
        forge.state().issues.get_mut(&late).expect("child").parent = parent;
        whole.by_the_text(
            "add --handle <handle> --step <new> --kind issue --issue <issue> --blocked-by <step> --note <note>",
            &[("<new>", "late"), ("<issue>", &late), ("<step>", "s1"), ("<note>", "late")],
        );
        whole.trips("late:advance-1", "late own", 250);
        is_in(&whole, Phase::Closing);
        whole.goes_to_its_end();
        whole.did(&[("land s1", 1), ("land late", 1), ("search late ", 2)]);
    }

    /// Nobody who may review answers for a while, first for the child and then for the
    /// epic: the run waits, and nothing lands or closes unread. A child goes on without
    /// Sonnet, whose place the epic's review fills, which waits for Sonnet too.
    #[test]
    fn reviewers_that_are_away_for_a_while_are_waited_for() {
        let whole = one(ForgeKind::GitHub, &[]);
        set_test_pace(Some(Pace::fake(Host::now())));
        let away = |calls: usize| {
            for program in ["codex", "claude", "sonnet"] {
                let calls = vec![Call::Fail; calls];
                whole.machine.panel.script(program, &calls);
            }
        };
        away(6);
        whole.stops_at("@cycle-1:grand-review-2");
        whole.did(&[("search s1 codex", 1), ("search s1 ", 1), ("land s1", 1)]);
        away(20);
        whole.goes_to_its_end();
        whole.did(&[("search 1-1 ", 7)]);
    }

    /// Whether a reviewer of the epic began a conversation, and `why` by its record.
    fn is_begun(whole: &Whole, why: &str) -> bool {
        let mut dirs = vec![whole.host.looped.scratch()];
        let mut is_begun = false;
        while let Some(dir) = dirs.pop() {
            for one in fs::read_dir(&dir).expect("a folder") {
                let at = one.expect("one").path();
                if at.is_dir() && !at.is_symlink() {
                    dirs.push(at);
                } else if at.ends_with(CONVERSATION) {
                    let text = fs::read_to_string(&at).expect("a conversation");
                    let kept: serde_json::Value = serde_json::from_str(&text).expect("it");
                    let all = kept["body"]["generations"].as_array().expect("some");
                    is_begun |= all.iter().any(|it| it["began"] == why);
                }
            }
        }
        is_begun
    }

    /// The default branch gets another history with the same files, so that no commit on
    /// it is the child's landing any more.
    fn rewritten(whole: &Whole) {
        let project = names(whole.kind).app;
        let at = whole.at().join(project);
        let served = at.join("served.git");
        let from = served.display().to_string();
        git(&at, &["clone", "-q", &from, "rewritten"]);
        let other = at.join("rewritten");
        git(&other, &["commit", "-q", "--amend", "-m", "Again"]);
        git(&other, &["push", "-q", "origin", "HEAD:again"]);
        let head = git(&other, &["rev-parse", "HEAD"]);
        git(&served, &["update-ref", "refs/heads/main", &head]);
        let mut state = whole.host.looped.world.forge.state();
        let main = state.branches.get_mut(&format!("{project}:main"));
        main.expect("main").head = head;
        drop(state);
    }

    /// The epic's evidence has gaps, and its sessions break off: Sonnet reads nothing of
    /// the child, no commit is known for its landing, and Astra is gone when the repair
    /// is checked, so that Opus begins a new conversation in its place.
    fn with_gaps(kind: ForgeKind) {
        let mut whole = one(kind, &["1-1"]);
        set_test_pace(Some(Pace::fake(Host::now())));
        whole.machine.panel.script("sonnet", &[Call::Fail; 6]);
        whole.stops_at("after s1:land-1");
        whole.takes_over();
        whole.stops_at("@cycle-1:epic-snapshot-1");
        rewritten(&whole);
        whole.stops_at("after @cycle-1:epic-snapshot-1");
        whole.takes_over();
        whole.stops_at("@cycle-1:grand-check-1");
        let frozen = of_cycle(&whole.host.run, 1).expect("read");
        let frozen = frozen.expect("a whole snapshot").0.gathered;
        let sure = &frozen.changes[0].sure;
        assert!(sure.starts_with("unknown: "), "{sure}");
        // What Sonnet didn't read of the child is examined in the epic's review.
        assert_eq!(frozen.carried.len(), 1, "{:?}", frozen.carried);
        assert!(!is_begun(&whole, "stand-in"));
        whole.machine.panel.script("codex", &[Call::Fail; 20]);
        whole.goes_to_its_end();
        assert!(is_begun(&whole, "stand-in"));
        whole.did(&[
            ("search s1 codex", 1),
            ("search s1 ", 1),
            ("land s1", 1),
            ("check @repairs-1 claude", 2),
        ]);
        whole.did(&REPAIRED);
    }

    #[test]
    fn an_epic_with_gaps_in_its_evidence_closes_on_github() {
        with_gaps(ForgeKind::GitHub);
    }

    #[test]
    fn an_epic_with_gaps_in_its_evidence_closes_on_gitlab() {
        with_gaps(ForgeKind::GitLab);
    }

    /// Somebody else's commit lands on the default branch.
    fn others(whole: &Whole, file: &str) {
        let project = names(whole.kind).app;
        let at = whole.at().join(project);
        let name = format!("other-{file}");
        let other = at.join(&name);
        let served = at.join("served.git").display().to_string();
        git(&at, &["clone", "-q", &served, &name]);
        fs::write(other.join(file), "Theirs.\n").expect("file");
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-q", "-m", "Theirs"]);
        git(&other, &["push", "-q", "origin", "HEAD:main"]);
        let head = git(&other, &["rev-parse", "HEAD"]);
        let mut state = whole.host.looped.world.forge.state();
        let main = state.branches.get_mut(&format!("{project}:main"));
        main.expect("main").head = head;
        drop(state);
    }

    /// Others land between a review and its landing, between the snapshot and the
    /// review, and before the check of the repairs. The epic takes no more children, so
    /// the repair is a step alone.
    #[test]
    fn a_target_that_moves_and_a_full_epic_hold_nothing_up() {
        let whole = one(ForgeKind::GitHub, &["1-1"]);
        let forge = whole.host.looped.world.forge.clone();
        forge.state().child_limit = Some(1);
        whole.stops_at("s1:land-1");
        others(&whole, "one.md");
        whole.stops_at("@cycle-1:grand-review-1");
        others(&whole, "two.md");
        whole.stops_at("@cycle-1:grand-check-1");
        others(&whole, "three.md");
        whole.goes_to_its_end();
        whole.did(&[("search s1 ", 2), ("land s1", 1)]);
        whole.did(&REPAIRED);
        let children = forge
            .state()
            .issues
            .values()
            .filter(|it| it.parent.is_some())
            .count();
        assert_eq!(children, 1);
        assert_eq!(forge.state().created.len(), 1);
    }

    /// The first session goes on after a second one took the epic over. Its landing, which
    /// ran already, is the only one. Whatever it asks for next is refused, though a step
    /// is ready, and the second one closes the epic undisturbed.
    #[test]
    fn of_two_sessions_only_the_second_goes_on() {
        let app = names(ForgeKind::GitHub).app;
        let steps = [("s1", app, ""), ("s2", app, "")];
        let plot = Plot::default();
        let mut whole = Whole::answered("broken_epic", ForgeKind::GitHub, &steps, plot);
        whole.stops_at("s1:land-1");
        let mut jobs = whole.host.live_jobs().into_iter();
        let (job, words) = jobs.find(|(name, _)| name == "s1:land-1").expect("one");
        let words: Vec<&str> = words[2..].iter().map(String::as_str).collect();
        let first = (whole.host.run.clone(), whole.handle.clone());
        whole.takes_over();
        let second = whole.in_session(first);
        let done = whole.does(&job, &words);
        whole.host.ended(&job, &done);
        let forge = whole.host.looped.world.forge.clone();
        let before = forge.state().calls.clone();
        let refused = whole.host.call_at(&Pace::fake(Host::now()), &[]);
        let refused = refused.map(drop).expect_err("the first session goes on");
        assert_eq!(refused, "session 1 has ended: nothing was started");
        let close = format!("step --handle {} close s1", whole.handle);
        let refused = expand(close.split(' ').map(OsString::from).collect());
        let refused = refused.expect_err("the first session closes it");
        assert!(
            refused.ends_with("session 1 has ended; nothing was changed"),
            "{refused}"
        );
        assert_eq!(forge.state().calls, before);
        assert_eq!(whole.host.live_jobs(), []);
        whole.in_session(second);
        whole.goes_to_its_end();
        whole.did(&[("land s1", 1), ("land s2", 1), ("search 1-1 ", 7)]);
    }

    /// The operator cancels while s1 lands and s2 goes on (#10628), when `sent` with the
    /// merge under way and else before it. Nothing more starts, only a merge that was
    /// sent is made, and the loop that is resumed waits for the old session's agent and
    /// then lands what is left, each step once.
    fn cancelled_at_a_landing(kind: ForgeKind, sent: bool) {
        let app = names(kind).app;
        let steps = [("s1", app, ""), ("s2", app, "")];
        let mut whole = Whole::answered("broken_epic", kind, &steps, Plot::default());
        whole.stops_at("s2:advance-1");
        let job = |name: &str| {
            let mut jobs = whole.host.live_jobs().into_iter();
            let (_, words) = jobs.find(|(job, _)| job == name).expect("one");
            let words: Vec<&str> = words[2..].iter().map(String::as_str).collect();
            whole.does(name, &words)
        };
        if sent {
            whole.cancels.set(true);
            let done = job("s1:land-1");
            assert!(
                done.lines.contains(&"merged s1".to_owned()),
                "{:?}",
                done.lines
            );
        }
        let ended = whole.host.looped.end_as(true).expect("loop-end");
        assert!(ended[0].starts_with("stop\tcancelled\t"), "{ended:?}");
        let still = |what: &str| {
            ended
                .iter()
                .any(|it| it.starts_with("still\t") && it.contains(what))
        };
        assert!(still("`session 1` still at work"), "{ended:?}");
        assert!(still("land-1: process "), "{ended:?}");
        let refused = whole.host.call_at(&Pace::fake(Host::now()), &[]);
        let refused = refused
            .map(drop)
            .expect_err("the cancelled session goes on");
        assert_eq!(refused, "session 1 has ended: nothing was started");
        // A job that was started before begins nothing.
        assert_eq!(job("s2:advance-1").lines, ["held s2: the run drains"]);
        if !sent {
            let done = job("s1:land-1");
            let why = "blocked the operator cancelled the invocation";
            assert!(done.lines.contains(&why.to_owned()), "{:?}", done.lines);
        }
        whole.did(&[("land ", usize::from(sent))]);
        for (name, _) in whole.host.live_jobs() {
            whole.host.lose_job(&name);
        }
        let n = whole.host.run.session().0;
        whole.follows();
        // The old session's agent has not ended: the new one starts nothing beside it.
        whole.stops_at("action judge recovering");
        let held = whole.by_the_text("recover --handle <handle>", &[]);
        let works = |it: &String| it.contains("`session 1` still at work");
        assert!(held.iter().any(works), "{held:?}");
        assert_eq!(whole.host.live_jobs(), []);
        whole.host.agent_of(n, &format!("s{n}"), Says::Ended);
        whole.stops_at("after s2:land-*");
        whole.did(&[("land s1", 1), ("land s2", 1)]);
    }

    #[test]
    fn a_cancellation_lands_nothing_more_on_github() {
        cancelled_at_a_landing(ForgeKind::GitHub, false);
    }

    #[test]
    fn a_cancellation_lands_nothing_more_on_gitlab() {
        cancelled_at_a_landing(ForgeKind::GitLab, false);
    }

    #[test]
    fn a_merge_sent_before_a_cancellation_is_finished_on_github() {
        cancelled_at_a_landing(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_merge_sent_before_a_cancellation_is_finished_on_gitlab() {
        cancelled_at_a_landing(ForgeKind::GitLab, true);
    }

    /// The first session is taken over while it reads the PR that its landing merged: it
    /// starts nothing more, and tells the epic nothing.
    #[test]
    fn a_session_that_is_taken_over_while_it_looks_starts_nothing() {
        let app = names(ForgeKind::GitHub).app;
        let steps = [("s1", app, ""), ("s2", app, "")];
        let plot = Plot::default();
        let mut whole = Whole::answered("broken_epic", ForgeKind::GitHub, &steps, plot);
        whole.stops_at("s1:land-1");
        let mut jobs = whole.host.live_jobs().into_iter();
        let (job, words) = jobs.find(|(name, _)| name == "s1:land-1").expect("one");
        let words: Vec<&str> = words[2..].iter().map(String::as_str).collect();
        let done = whole.does(&job, &words);
        whole.host.ended(&job, &done);
        let ledger = whole.host.looped.dir().join(LEDGER);
        let alone = fs::read_to_string(&ledger).expect("the ledger");
        let first = (whole.host.run.clone(), whole.handle.clone());
        whole.takes_over();
        let taken = fs::read_to_string(&ledger).expect("the ledger");
        let second = whole.in_session(first);
        // The loop's own record of it comes only while the first session reads.
        fs::write(&ledger, alone).expect("the ledger");
        let forge = whole.host.looped.world.forge.clone();
        let epic = whole.host.looped.epic;
        let before = format!("{:?}", forge.state().issues[epic]);
        let comes = move || fs::write(&ledger, &taken).expect("the ledger");
        let hook = CallHook(Box::new(comes));
        forge.state().before.insert("read_change".to_owned(), hook);
        let refused = whole.host.call_at(&Pace::fake(Host::now()), &[]);
        let refused = refused.map(drop).expect_err("the first session goes on");
        assert_eq!(refused, "session 1 has ended: nothing was started");
        assert!(forge.state().before.is_empty(), "it read nothing");
        assert_eq!(format!("{:?}", forge.state().issues[epic]), before);
        assert_eq!(whole.host.live_jobs(), []);
        whole.in_session(second);
        whole.goes_to_its_end();
        whole.did(&[("land s1", 1), ("land s2", 1), ("search 1-1 ", 7)]);
    }

    /// A person closes the child while its PR is reviewed: nothing lands, and the
    /// operator is asked.
    #[test]
    fn a_child_that_a_person_closes_is_asked_about() {
        let whole = one(ForgeKind::GitLab, &[]);
        let forge = whole.host.looped.world.forge.clone();
        whole.stops_at("s1:advance-1");
        let child = format!("{}#2", names(ForgeKind::GitLab).app);
        let mut state = forge.state();
        let issue = state.issues.get_mut(&child).expect("child");
        issue.open = false;
        issue.closer = Some(Closer::Other(Some("ann".to_owned())));
        drop(state);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let asked = format!("{child} was closed by a person or a push while step s1 is agreed");
        assert!(lines.iter().any(|it| it.contains(&asked)), "{lines:?}");
        whole.did(&[("land ", 0)]);
    }

    /// An epic of one child that Sonnet read nothing of: that is handed on to the epic's
    /// review.
    fn handed_on(kind: ForgeKind, plot: Plot) -> Whole {
        let whole = Whole::answered("broken_epic", kind, &[("s1", names(kind).app, "")], plot);
        whole.machine.panel.script("sonnet", &[Call::Fail; 2]);
        whole
    }

    /// The item is about the PR's description and its commit message (#10650). Each
    /// reviewer that has it reads both and answers it at once.
    fn about_a_description(kind: ForgeKind) {
        let plot = Plot {
            finds: vec![found(
                "s1",
                "The description of the pull request names no order",
                "lib/s1.ex:1",
            )],
            fails: vec!["s1"],
            unchecked: true,
            told: &["Build s1\n\nIt works.", "# Commit ", "Merge it"],
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let whole = Whole::answered("broken_epic", kind, &steps, plot);
        whole.goes_to_its_end();
        let frozen = of_cycle(&whole.host.run, 1).expect("read").expect("whole");
        assert_eq!(frozen.0.gathered.carried.len(), 1);
        whole.did(&[("search 1-1 ", 7), ("position 1-1 ", 0)]);
    }

    #[test]
    fn an_item_about_a_description_is_examined_on_github() {
        about_a_description(ForgeKind::GitHub);
    }

    #[test]
    fn an_item_about_a_description_is_examined_on_gitlab() {
        about_a_description(ForgeKind::GitLab);
    }

    /// Nothing counts the item as met, no repair is made for it, and only the operator's
    /// summary names it.
    fn stays_open(whole: &Whole) {
        whole.goes_to_its_end();
        // Two attempts of Astra and two of its stand-in, and two of the specialist.
        whole.did(&[
            ("search 1-1 ", 7 + 3 + 1),
            ("sort 1-1 ", 0),
            ("position 1-1 ", 2),
            ("search b", 0),
            ("search 1-2 ", 0),
            ("land ", 1),
        ]);
        let result = epic_snapshot::cycle_dir(&whole.host.run, 1).join("round-1/result.json");
        let result = fs::read_to_string(result).expect("the result");
        let result: serde_json::Value = serde_json::from_str(&result).expect("json");
        let of = |name: &str| result["body"][name].as_u64().expect("a number");
        assert_eq!(of("examined") + 1, of("owed"));
        let unseen = result["body"]["unseen"][0]["carried"].as_str();
        let unseen = unseen.expect("the item");
        let summary = fs::read_to_string(whole.host.run.dir.join("summary.md"));
        let summary = summary.expect("the summary");
        let named = format!("- item {unseen}: ");
        assert!(summary.contains(&named), "{summary}");
        let epic = whole.host.looped.epic;
        let comments = (whole.host.looped.world.forge.state().issues[epic].comments).clone();
        assert!(!comments.iter().any(|it| it.body.contains(&named)));
        let count = "Nobody could examine 1 obligation";
        assert!(comments.iter().any(|it| it.body.contains(count)));
    }

    #[test]
    fn an_item_that_nobody_sees_stays_open_by_name_on_github() {
        stays_open(&handed_on(ForgeKind::GitHub, unseen()));
    }

    #[test]
    fn an_item_that_nobody_sees_stays_open_by_name_on_gitlab() {
        stays_open(&handed_on(ForgeKind::GitLab, unseen()));
    }

    /// That the negotiators saw it met on one cycle's trees says nothing of the next
    /// cycle's: there it is discussed anew, and stays open by name.
    #[test]
    fn what_was_met_in_a_cycle_is_open_again_when_the_next_does_not_see_it() {
        let plot = Plot {
            finds: vec![found("1-1", "Every order is lost", "lib/s1.ex:1")],
            unseen: Some("The requirement `"),
            met: Some("1"),
            ..Plot::default()
        };
        let steps = [("s1", names(ForgeKind::GitHub).app, "")];
        let whole = Whole::answered("broken_epic", ForgeKind::GitHub, &steps, plot);
        whole.goes_to_its_end();
        // The way to repair the defect takes a second exchange.
        whole.did(&[
            ("position 1-1 ", 4),
            ("position 1-2 ", 0),
            ("position 2-1 ", 2),
            ("search 3-1 ", 0),
        ]);
        let summary = fs::read_to_string(whole.host.run.dir.join("summary.md"));
        let summary = summary.expect("the summary");
        assert!(summary.contains("\n- requirement "), "{summary}");
    }

    fn unseen() -> Plot {
        Plot {
            unseen: Some("The item `"),
            ..Plot::default()
        }
    }

    /// An earlier build froze no texts of the PRs, and held the round for good once
    /// everybody had answered. The next session goes on from that record.
    fn goes_on_from_an_earlier_build(kind: ForgeKind) {
        let mut whole = handed_on(kind, unseen());
        whole.stops_at("after @cycle-1:epic-snapshot-1");
        let cycle = epic_snapshot::cycle_dir(&whole.host.run, 1);
        let read = |name: &str| fs::read_to_string(cycle.join(name)).expect(name);
        let mut frozen: serde_json::Value =
            serde_json::from_str(&read("snapshot.json")).expect("it");
        let body = frozen["body"].as_object_mut().expect("a body");
        assert!(body.remove("told").is_some());
        let frozen = serde_json::to_string_pretty(&frozen).expect("text") + "\n";
        let (old, new) = (read("snapshot.id"), Digest::of(&frozen).to_string());
        fs::write(cycle.join("snapshot.json"), &frozen).expect("written");
        fs::write(cycle.join("snapshot.id"), format!("{new}\n")).expect("written");
        let open = read("to-judge.json").replace(old.trim(), &new);
        fs::write(cycle.join("to-judge.json"), open).expect("written");
        whole.takes_over();

        let claims = cycle.join("round-1/claims.json");
        let is_found = claims.clone();
        *whole.halts.borrow_mut() =
            Box::new(move |at| at.starts_with("after ") && is_found.exists());
        whole.goes();
        *whole.halts.borrow_mut() = Box::new(|_| false);
        for made in [claims, cycle.join("round-1/sorting.json")] {
            let _ = fs::remove_file(made);
        }
        let discussion = with_keeper(&whole);
        fs::remove_dir_all(&discussion).expect("the discussion");
        let held = serde_json::json!({
            "version": 1,
            "questions": [],
            "held": "1 obligation(s) were examined by nobody",
            "uncertain": [],
            "done": false,
            "run": null,
            "lines": [],
        });
        let held = serde_json::to_string_pretty(&held).expect("text") + "\n";
        fs::write(cycle.join("driver/stand-round-1.json"), held).expect("written");
        whole.takes_over();
        stays_open(&whole);
    }

    #[test]
    fn a_round_that_an_earlier_build_held_goes_on_on_github() {
        goes_on_from_an_earlier_build(ForgeKind::GitHub);
    }

    #[test]
    fn a_round_that_an_earlier_build_held_goes_on_on_gitlab() {
        goes_on_from_an_earlier_build(ForgeKind::GitLab);
    }

    /// The folder of the discussion of the epic's first round.
    fn with_keeper(whole: &Whole) -> PathBuf {
        let root = epic_snapshot::folder(&whole.host.run).join(REVIEWS);
        let keeper = Keeper {
            root: &root,
            subject: whole.host.looped.epic,
            unit: &Unit::Epic { cycle: 1 },
        };
        keeper.discussion(1)
    }
}
