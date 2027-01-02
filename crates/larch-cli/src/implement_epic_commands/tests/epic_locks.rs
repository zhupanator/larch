//! The writers' lock, the later-session guard, and one loop per epic (#9144),
//! on both fake forges with a fake clock: a protocol-2 checkpoint reads,
//! composes, and writes under the epic's write lock, again on a changed body
//! and at most 5 times, reads back a write whose answer was lost, and refuses
//! a state behind a later session; `loop-start` takes the epic's loop lock,
//! puts it back when it fails, and `loop-end` lets go of it. Protocol 1 does
//! none of this.
#[cfg(test)]
mod epic_locks_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        Run,
        bindings::set_test_var,
        checkpoint::{CHANGED_FIVE_TIMES, checkpoint_with, queue_behind, write_failed},
        ledger::{StartedBy, issue_start, v2_loop_dir},
        locks::{
            EpicLocks, LoopStart, Processes, SystemProcesses, epic_lock_name, find_loop_process,
            lock_dir, set_test_locks,
            stand_ins::{StandIn, gone_pid},
            take_loop,
        },
        looping::{LoopPlace, Stops, end_loop, start_loop},
    };
    use crate::launcher_support::{unread_stays, unreadable_stays};
    use larch_core::implement_epic::{
        blocks,
        forge::{Comment, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::{BodyEdit, CallHook, LostWrite};
    use std::{
        cell::Cell,
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
    };

    const OLDER: &str = "20260101T000000Z";
    const NEWER: &str = "20260102T000000Z";
    const PERSON: &str = "\nA person's line.\n";

    /// A protocol-2 run of session `key` on an epic with one child.
    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{}#2", n.app);
        world.forge.add_issue(&child, "Base", "A leaf.\n");
        world
            .forge
            .state()
            .issues
            .get_mut(&child)
            .expect("child")
            .parent = Some(n.epic.to_owned());
        protocol_two(&world.run, kind);
        world
    }

    fn protocol_two(run: &Run, kind: ForgeKind) {
        run.write("protocol", "2\n").expect("protocol");
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", names(kind).app)),
        )]);
        run.save_table(&table).expect("table");
        run.log("-", "- 2026-01-01T00:00:00Z note: a line")
            .expect("log");
    }

    /// A second run of the same epic, of session `key`.
    fn other_run(world: &World, kind: ForgeKind, key: &str) -> Run {
        let dir = world.scratch().join(format!("run-{key}"));
        fs::create_dir_all(dir.join("steps")).expect("run dir");
        let run = Run { dir };
        run.write("epic", &format!("{}\n", names(kind).epic))
            .expect("epic");
        run.write("session", &format!("2 {key}\n"))
            .expect("session");
        protocol_two(&run, kind);
        run
    }

    fn body(world: &World, kind: ForgeKind) -> String {
        world.forge.state().issues[names(kind).epic].body.clone()
    }

    fn set_body(world: &World, kind: ForgeKind, text: &str) {
        world
            .forge
            .state()
            .issues
            .get_mut(names(kind).epic)
            .expect("epic")
            .body = text.to_owned();
    }

    fn writes(world: &World) -> usize {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("write-body "))
            .count()
    }

    fn locks(world: &World, kind: ForgeKind) -> EpicLocks {
        EpicLocks::new(
            &world.scratch().join("locks"),
            kind,
            "forge.test",
            names(kind).epic,
        )
    }

    fn checkpoint_on(
        world: &World,
        run: &Run,
        pace: &super::super::Pace,
    ) -> Result<Vec<String>, String> {
        let transcripts = world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            world.dyn_forge(),
            pace,
            run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    /// A clock whose second `at` lets the lock at `path` go.
    fn let_go_at(at: i64, path: PathBuf) -> super::super::Pace {
        super::super::Pace::fake_then(0, move |now| {
            if now == at {
                fs::remove_file(&path).expect("let go");
            }
        })
    }

    fn checkpoint(world: &World) -> Result<Vec<String>, String> {
        checkpoint_on(world, &world.run, &super::super::Pace::fake(0))
    }

    fn comment(world: &World, kind: ForgeKind, key: &str, trusted: bool) {
        world
            .forge
            .state()
            .issues
            .get_mut(names(kind).epic)
            .expect("epic")
            .comments
            .push(Comment {
                id: format!("c-{key}"),
                author: if trusted { "run-bot" } else { "stranger" }.to_owned(),
                author_id: String::new(),
                trusted,
                body: format!(
                    "{}\n```text\nrow\n```\n",
                    blocks::comment_marker("costs", key, 1)
                ),
                created_at: String::new(),
                system: false,
                internal: false,
            });
    }

    fn later(key: &str, time: &str) -> String {
        format!(
            "later session {key} started {time}: this session's state is behind it, so the epic is left as it is; end this session"
        )
    }

    /// Rules 4 and 6: an edit between the read and the write is kept, the
    /// writer line comes first, and the lock is held at each read and write.
    fn edit_kept(kind: ForgeKind) {
        let world = world(kind);
        let lock = locks(&world, kind).write;
        {
            let mut state = world.forge.state();
            state
                .body_edits
                .push_back(BodyEdit::Append(PERSON.to_owned()));
            state.watch = Some(lock.clone());
        }
        checkpoint(&world).expect("checkpoint");
        let text = body(&world, kind);
        assert!(text.contains(PERSON), "{text}");
        let state = blocks::read_block(&text, "state").expect("state block");
        assert!(
            state.starts_with(&format!(
                "{}\nProtocol: 2\n",
                blocks::writer_line(OLDER, "2026-01-01T00:00:00Z")
            )),
            "{state}"
        );
        assert_eq!(writes(&world), 1);
        assert_eq!(
            world.forge.state().watched,
            ["read true", "write true", "read true", "write true"]
        );
        assert!(!lock.exists(), "the lock is let go");
    }

    /// Rule 4: an epic that changes at every read is refused after 5 tries.
    fn changes_every_read(kind: ForgeKind) {
        let world = world(kind);
        for _ in 0..5 {
            world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append(PERSON.to_owned()));
        }
        assert_eq!(checkpoint(&world), Err(CHANGED_FIVE_TIMES.to_owned()));
        assert_eq!(writes(&world), 0);
        assert_eq!(body(&world, kind), format!("Plan.\n{}", PERSON.repeat(5)));
        assert!(!locks(&world, kind).write.exists());
    }

    /// #9322: a forge that fails every body write, applying nothing, is
    /// named as failing, with its last error, not as a changed description.
    fn writes_fail(kind: ForgeKind) {
        let world = world(kind);
        world
            .forge
            .state()
            .failing
            .insert("write_epic_body".to_owned());
        assert_eq!(
            checkpoint(&world),
            Err(write_failed("failed: write_epic_body returned 502"))
        );
        assert_eq!(writes(&world), 0);
        assert_eq!(body(&world, kind), "Plan.\n");
        assert!(!locks(&world, kind).write.exists());
    }

    /// #9322: server errors mixed with a changed read keep rule 4's refusal.
    fn writes_fail_and_change(kind: ForgeKind) {
        let world = world(kind);
        {
            let mut state = world.forge.state();
            state.fail_times.insert("write_epic_body".to_owned(), 4);
            state
                .body_edits
                .push_back(BodyEdit::Append(PERSON.to_owned()));
        }
        assert_eq!(checkpoint(&world), Err(CHANGED_FIVE_TIMES.to_owned()));
        assert_eq!(writes(&world), 0);
        assert_eq!(body(&world, kind), format!("Plan.\n{PERSON}"));
    }

    /// #9322: a server error whose read back finds another writer's body is
    /// a change, not a failing forge.
    fn write_fails_on_a_change(kind: ForgeKind) {
        let world = world(kind);
        let forge = world.forge.clone();
        {
            let mut state = world.forge.state();
            state.failing.insert("write_epic_body".to_owned());
            state.before.insert(
                "write_epic_body".to_owned(),
                CallHook(Box::new(move || {
                    forge
                        .state()
                        .issues
                        .get_mut(names(kind).epic)
                        .expect("epic")
                        .body
                        .push_str(PERSON);
                })),
            );
        }
        assert_eq!(checkpoint(&world), Err(CHANGED_FIVE_TIMES.to_owned()));
        assert_eq!(writes(&world), 0);
        assert_eq!(body(&world, kind), format!("Plan.\n{PERSON}"));
    }

    /// Rule 3: a waiter fails past 300 seconds naming the holder's line; a
    /// holder whose process is gone is taken over at once; a waiter goes on
    /// once the holder lets go.
    fn lock_waits(kind: ForgeKind) {
        let world = world(kind);
        let lock = locks(&world, kind).write;
        fs::create_dir_all(lock.parent().expect("dir")).expect("lock dir");
        let held = format!(
            "{} checkpoint of {} {NEWER}\n",
            std::process::id(),
            names(kind).epic
        );
        fs::write(&lock, &held).expect("held");
        let pace = super::super::Pace::fake(0);
        assert_eq!(
            checkpoint_on(&world, &world.run, &pace),
            Err(format!(
                "the epic's lock {} is held by {}: the epic is left as it is",
                lock.display(),
                held.trim()
            ))
        );
        assert!(pace.now() >= 300, "{}", pace.now());
        assert_eq!(writes(&world), 0);
        assert_eq!(fs::read_to_string(&lock).expect("kept"), held);

        fs::write(&lock, format!("{} checkpoint of x k\n", gone_pid())).expect("dead");
        let pace = super::super::Pace::fake(0);
        checkpoint_on(&world, &world.run, &pace).expect("taken over");
        assert_eq!(pace.now(), 0, "at once");
        assert_eq!(writes(&world), 1);
        assert!(!lock.exists());

        fs::write(&lock, &held).expect("held");
        let mut table = world.run.table().expect("table");
        table.steps[0].note = "changed".to_owned();
        world.run.save_table(&table).expect("table");
        let pace = let_go_at(2, lock);
        checkpoint_on(&world, &world.run, &pace).expect("after the wait");
        assert_eq!(pace.now(), 2, "at the first look after");
        assert_eq!(writes(&world), 2);
    }

    /// Rule 6 with two clients whose locks are in different directories, so
    /// only the compare orders them.
    fn interleaved(kind: ForgeKind) {
        // The older session resumes after the newer one wrote: refused.
        let world = world(kind);
        let newer = other_run(&world, kind, NEWER);
        let start = body(&world, kind);
        set_test_locks(Some(world.scratch().join("locks-b")));
        checkpoint_on(&world, &newer, &super::super::Pace::fake(0)).expect("newer");
        let written = body(&world, kind);
        // As the older session read it: before the newer one wrote anything.
        // Its comments are left out, so only its writer line can refuse.
        set_body(&world, kind, &start);
        {
            let mut state = world.forge.state();
            state
                .issues
                .get_mut(names(kind).epic)
                .expect("epic")
                .comments
                .clear();
            state
                .body_edits
                .push_back(BodyEdit::Replace(written.clone()));
        }
        set_test_locks(Some(world.scratch().join("locks-a")));
        assert_eq!(
            checkpoint(&world),
            Err(later(NEWER, "2026-01-02T00:00:00Z"))
        );
        assert_eq!(body(&world, kind), written, "the newer state is kept");
        drop(world);

        // The newer session resumes after the older one wrote: made again.
        let world = self::world(kind);
        let newer = other_run(&world, kind, NEWER);
        let start = body(&world, kind);
        set_test_locks(Some(world.scratch().join("locks-a")));
        checkpoint(&world).expect("older");
        let written = body(&world, kind);
        set_body(&world, kind, &start);
        world
            .forge
            .state()
            .body_edits
            .push_back(BodyEdit::Replace(written));
        set_test_locks(Some(world.scratch().join("locks-b")));
        checkpoint_on(&world, &newer, &super::super::Pace::fake(0)).expect("newer");
        let text = body(&world, kind);
        assert!(
            text.contains(&blocks::writer_line(NEWER, "2026-01-02T00:00:00Z")),
            "{text}"
        );
        let markers: Vec<String> = world.forge.state().issues[names(kind).epic]
            .comments
            .iter()
            .filter_map(|comment| comment.body.lines().next().map(str::to_owned))
            .collect();
        for key in [OLDER, NEWER] {
            assert!(
                markers.contains(&blocks::comment_marker("timeline", key, 1)),
                "{markers:?}"
            );
        }
    }

    /// Rule 6 by a comment alone: trusted counts, untrusted and other key
    /// forms are ignored.
    fn guard_by_comment(kind: ForgeKind) {
        let world = world(kind);
        let older = other_run(&world, kind, "20251231T000000Z");
        checkpoint_on(&world, &older, &super::super::Pace::fake(0)).expect("older");
        comment(&world, kind, "20260103T000000Z", false);
        comment(&world, kind, "not-a-time", true);
        let before = body(&world, kind);
        checkpoint(&world).expect("untrusted and other forms are ignored");
        assert_ne!(body(&world, kind), before);
        comment(&world, kind, "20260104T000000Z", true);
        let before = body(&world, kind);
        let writes_before = writes(&world);
        assert_eq!(
            checkpoint(&world),
            Err(later("20260104T000000Z", "2026-01-04T00:00:00Z"))
        );
        assert_eq!(body(&world, kind), before);
        assert_eq!(writes(&world), writes_before);
    }

    /// Rule 5: a write applied whose answer was lost is not made twice; one
    /// that applied nothing is made again once.
    fn lost_answer(kind: ForgeKind) {
        let world = world(kind);
        world
            .forge
            .state()
            .lost_writes
            .push_back(LostWrite::Applied);
        checkpoint(&world).expect("applied");
        assert_eq!(writes(&world), 1);
        let state = blocks::read_block(&body(&world, kind), "state").expect("state");
        assert!(state.contains("Protocol: 2"), "{state}");

        let world = self::world(kind);
        world
            .forge
            .state()
            .lost_writes
            .push_back(LostWrite::Dropped);
        checkpoint(&world).expect("dropped");
        assert_eq!(writes(&world), 1);
        assert!(blocks::read_block(&body(&world, kind), "state").is_some());
    }

    /// #9157 rule 10: a run with `run.tsv` keeps the body its last
    /// confirmed write left in `epic.md`; a refused write leaves it as it was.
    fn epic_md_kept(kind: ForgeKind) {
        let world = world(kind);
        world.run.write("run.tsv", "epic\tx\n").expect("run.tsv");
        world.run.write("epic.md", "as read\n").expect("epic.md");
        checkpoint(&world).expect("checkpoint");
        assert_eq!(world.run.read("epic.md"), body(&world, kind));
        let kept = world.run.read("epic.md");
        let mut table = world.run.table().expect("table");
        table.steps[0].note = "changed".to_owned();
        world.run.save_table(&table).expect("table");
        for _ in 0..5 {
            world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append(PERSON.to_owned()));
        }
        assert!(checkpoint(&world).is_err());
        assert_eq!(world.run.read("epic.md"), kept);
    }

    fn checkpoints(kind: ForgeKind) {
        epic_md_kept(kind);
        edit_kept(kind);
        changes_every_read(kind);
        writes_fail(kind);
        writes_fail_and_change(kind);
        write_fails_on_a_change(kind);
        lock_waits(kind);
        interleaved(kind);
        guard_by_comment(kind);
        lost_answer(kind);
    }

    #[test]
    fn protocol_two_checkpoints_on_github() {
        checkpoints(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_two_checkpoints_on_gitlab() {
        checkpoints(ForgeKind::GitLab);
    }

    // ---- The loop lock --------------------------------------------------

    struct NoStops;

    impl Stops for NoStops {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    /// Stopped from the `n`th question on.
    struct StopAt {
        asked: Cell<u32>,
        at: u32,
    }

    impl Stops for StopAt {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            self.asked.set(self.asked.get() + 1);
            self.asked.get() >= self.at
        }
    }

    /// A continuation file that passes the continuation check.
    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    fn plugin_root() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable plugin root per test
        let references = root.path().join("skills/implement-epic/references");
        fs::create_dir_all(references.join("v2")).expect("references");
        fs::write(
            references.join("session.md"),
            "Session {{session}} of {{epic}}.\n",
        )
        .expect("brief");
        fs::write(
            references.join("v2/session.md"),
            "Session {{session}} of {{epic}}, protocol {{protocol}}.\n",
        )
        .expect("v2 brief");
        root
    }

    fn lookup(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(name, value)| (format!("LARCH_IMPLEMENT_EPIC_{name}"), value.clone()))
            .collect();
        move |name| map.get(name).cloned()
    }

    struct Loops {
        world: World,
        root: tempfile::TempDir,
        kind: ForgeKind,
    }

    impl Loops {
        fn new(kind: ForgeKind) -> Self {
            Self {
                world: world(kind),
                root: plugin_root(),
                kind,
            }
        }

        fn epic(&self) -> &'static str {
            names(self.kind).epic
        }

        fn scratch(&self, name: &str) -> PathBuf {
            self.world.scratch().join(name)
        }

        fn dir(&self, name: &str) -> PathBuf {
            v2_loop_dir(&self.scratch(name), "forge.test", self.epic())
        }

        fn locks(&self) -> EpicLocks {
            locks(&self.world, self.kind)
        }

        fn start_with(
            &self,
            name: &str,
            settings: &[(&str, String)],
            stops: &dyn Stops,
        ) -> Result<Vec<String>, String> {
            let scratch = self.scratch(name);
            start_loop(
                &LoopPlace {
                    scratch: &scratch,
                    epic: self.epic(),
                    root: self.root.path(),
                    workdir: &scratch,
                    limit: None,
                    asap: false,
                    started_by: StartedBy::Loop,
                    debugged: false,
                },
                None,
                &|| Ok(scratch.join("driver.jsonl")),
                &lookup(settings),
                &super::super::Pace::fake(0),
                stops,
                &|| Ok(super::super::panel(&[])),
            )
        }

        fn start(&self, name: &str, pid: u32) -> Result<Vec<String>, String> {
            self.start_with(
                name,
                &[("PROTOCOL", "2".to_owned()), ("LOOP_PID", pid.to_string())],
                &NoStops,
            )
        }

        fn lock(&self) -> Option<String> {
            fs::read_to_string(self.locks().looping).ok()
        }

        /// End the loop `name`'s last session with `verdict`.
        fn end(&self, name: &str, pid: u32, verdict: &str) -> Vec<String> {
            let dir = self.dir(name);
            let ledger = fs::read_to_string(dir.join("sessions.tsv")).expect("sessions");
            let mut cells = ledger.lines().last().expect("line").split('\t');
            let session = cells.next().expect("session").to_owned();
            let id = cells.next().expect("id").to_owned();
            let run = self.scratch(&format!("{name}-run-{session}"));
            fs::create_dir_all(&run).expect("run");
            fs::write(run.join("protocol"), "2\n").expect("protocol");
            fs::write(
                run.join("run.tsv"),
                format!("epic\t{}\nsession\t{session}\nid\t{id}\n", self.epic()),
            )
            .expect("run.tsv");
            let continuation = run.join("continue.md");
            fs::write(&continuation, CONTINUATION).expect("continuation");
            let set_open = |open| {
                for issue in self.world.forge.state().issues.values_mut() {
                    issue.open = open;
                }
            };
            let summary = if verdict == "done" {
                set_open(false);
                super::super::loop_ledger::loop_ledger_tests::finished(&run)
            } else {
                run.join("summary.md")
            };
            if verdict == "ask" {
                fs::write(
                    run.join("waiting.tsv"),
                    "kind\tref\tholds\tsince\twhy\nquestion\tq1\t-\t2026-01-01T00:00:00Z\tWhich way?\n",
                )
                .expect("waiting");
            }
            let word = if verdict == "ask" { "blocked" } else { verdict };
            let summary_line = if verdict == "done" {
                summary.display().to_string()
            } else {
                "none".to_owned()
            };
            fs::write(
                dir.join(format!("session-{session}.md")),
                format!(
                    "session: {session}\nverdict: {word}\nrun: {}\ncontinuation: {}\nsummary: {summary_line}\nwhy: a reason\n",
                    run.display(),
                    continuation.display()
                ),
            )
            .expect("hand-back");
            let printed = end_loop(
                &dir,
                &lookup(&[("LOOP_PID", pid.to_string())]),
                &super::super::Pace::fake(0),
            )
            .expect("end");
            // For the next loop.
            set_open(true);
            printed
        }
    }

    fn live_message(loops: &Loops, pid: u32, name: &str) -> String {
        format!(
            "a live loop of {} runs: process {pid}, loop {}, holds {}. Go on in that session, or end it first: a loop whose process is gone is taken over",
            loops.epic(),
            loops.dir(name).display(),
            loops.locks().looping.display()
        )
    }

    /// Acceptance 7 and 9 on one forge.
    fn one_loop(kind: ForgeKind) {
        let loops = Loops::new(kind);
        let (a, b) = (StandIn::new(), StandIn::new());
        let first = loops.start("one", a.pid()).expect("first loop");
        assert_eq!(first[0], "protocol\t2");
        assert!(
            loops
                .lock()
                .expect("lock")
                .starts_with(&format!("{}\t", a.pid()))
        );

        // A second live loop is refused, writing nothing to its directory.
        assert_eq!(
            loops.start("two", b.pid()),
            Err(live_message(&loops, a.pid(), "one"))
        );
        assert!(!loops.dir("two").exists());

        // The first loop's own next start goes on; `start` keeps the lock.
        assert!(
            loops
                .start("one", a.pid())
                .expect("next")
                .contains(&"session\t2".to_owned())
        );
        let held = loops.lock().expect("held");
        assert!(loops.end("one", a.pid(), "next")[0].starts_with("start\t"));
        assert_eq!(loops.lock(), Some(held));

        // `stop …`, `ask …` and `done` let it go; a new start takes it again.
        for (verdict, first_word) in [("blocked", "stop"), ("ask", "ask"), ("done", "done")] {
            loops.start("one", a.pid()).expect("start");
            assert!(loops.lock().is_some());
            let lines = loops.end("one", a.pid(), verdict);
            assert_eq!(
                lines[0].split_whitespace().next(),
                Some(first_word),
                "{lines:?}"
            );
            assert_eq!(loops.lock(), None, "{verdict}");
        }

        // A lock held by another loop's process is not let go.
        loops.start("two", b.pid()).expect("b takes the free lock");
        loops.start("one", a.pid()).expect_err("b is live");
        let held = loops.lock().expect("b holds");
        loops.end("one", a.pid(), "blocked");
        assert_eq!(loops.lock(), Some(held));

        // A lock whose process is gone is taken over.
        drop(b);
        loops.start("one", a.pid()).expect("taken over");
        assert!(
            loops
                .lock()
                .expect("lock")
                .starts_with(&format!("{}\t", a.pid()))
        );

        // A pid now held by a process started later is taken over.
        let c = StandIn::new();
        fs::write(
            loops.locks().looping,
            format!("{}\tMon Jan  1 00:00:00 2001\t/elsewhere\tmark\n", c.pid()),
        )
        .expect("reused");
        loops.start("three", a.pid()).expect("reused pid");
        assert!(
            loops
                .lock()
                .expect("lock")
                .starts_with(&format!("{}\t", a.pid()))
        );
    }

    /// #9945: only a lock that isn't there is free. One that can't be read or
    /// names no process refuses the start, is named, and stays as it is.
    #[test]
    fn a_loop_lock_that_tells_no_holder_admits_no_loop() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let loops = Loops::new(kind);
            let a = StandIn::new();
            let lock = loops.locks().looping;
            fs::create_dir_all(lock.parent().expect("dir")).expect("dir");
            for bytes in [
                &b"7\tnow\t/d\xff\tm\n"[..],
                b"no process\n",
                b"0\t-\t/d\tm\n",
                b"7\t\t/d\tm\n",
                b"",
            ] {
                fs::write(&lock, bytes).expect("lock");
                let refused = loops.start("one", a.pid()).expect_err("refused");
                assert!(refused.contains(&lock.display().to_string()), "{refused}");
                assert_eq!(fs::read(&lock).expect("lock"), bytes);
            }
            fs::write(&lock, "7\tnow\t/d\tm\n").expect("lock");
            unreadable_stays(&lock, || loops.start("one", a.pid())).expect_err("refused");
            // A lock whose holder is gone is taken over as before.
            fs::write(&lock, format!("{}\t-\t/gone\tmark\n", gone_pid())).expect("lock");
            loops.start("one", a.pid()).expect("taken over");
        }
    }

    /// #9945: a loop that an older larch started holds its lock where that one
    /// kept them, and is seen there until its process is gone.
    #[test]
    fn an_older_larchs_loop_admits_no_second_one() {
        let kind = ForgeKind::GitHub;
        let loops = Loops::new(kind);
        let a = StandIn::new();
        let older = StandIn::new();
        let temporary = loops.scratch("temporary");
        set_test_var("TMPDIR", &temporary.display().to_string());
        let dir = temporary.join(format!("implement-epic-locks.{}", nix::unistd::geteuid()));
        let lock = EpicLocks::new(&dir, kind, "forge.test", names(kind).epic).looping;
        fs::create_dir_all(&dir).expect("dir");
        let line = format!("{}\t-\t/older\tmark\n", older.pid());
        for text in [line.as_str(), "no process\n"] {
            fs::write(&lock, text).expect("lock");
            let refused = loops.start("one", a.pid()).expect_err("refused");
            assert!(refused.contains(&lock.display().to_string()), "{refused}");
            assert_eq!(loops.lock(), None);
        }
        fs::write(&lock, &line).expect("lock");
        drop(older);
        loops.start("one", a.pid()).expect("its process is gone");
        assert_eq!(fs::read_to_string(&lock).expect("left"), line);
    }

    /// #9945: a change of the plan that another checkpoint queued while this
    /// one wrote the epic is posted and not dropped.
    #[test]
    fn a_change_queued_meanwhile_is_posted() {
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        world
            .forge
            .add_issue(names(kind).epic, "[EPIC] Ship it", "Plan.\n");
        let note = world.run.dir.join("plan-note.md");
        let queued = note.clone();
        world.forge.state().before.insert(
            "write_epic_body".to_owned(),
            CallHook(Box::new(move || {
                fs::write(queued, "- theirs\n").expect("queued");
            })),
        );
        checkpoint_on(&world, &world.run, &super::super::Pace::fake(0)).expect("checkpoint");
        let comments = &world.forge.state().issues[names(kind).epic].comments;
        assert!(
            comments
                .iter()
                .any(|comment| comment.body.contains("- theirs"))
        );
        assert!(!note.exists());
    }

    /// #9945: a named pipe in the queue's place is refused and not waited on.
    #[test]
    fn a_named_pipe_in_place_of_the_queue_is_refused_at_once() {
        let dir = tempfile::tempdir().expect("dir");
        let pipe = dir.path().join("plan-note.md");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        let (told, tells) = std::sync::mpsc::channel();
        std::thread::spawn(move || told.send(queue_behind(&pipe, "- a change\n")));
        let ended = tells.recv_timeout(std::time::Duration::from_secs(10));
        ended.expect("no wait").expect_err("refused");
    }

    /// #9945: a queue that can't be read once the epic is written keeps the
    /// changes too, which no later checkpoint sees.
    #[test]
    fn a_change_is_queued_behind_what_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        world
            .forge
            .add_issue(names(kind).epic, "[EPIC] Ship it", "Plan.\n");
        let step = Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", names(kind).app)),
        );
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        let note = world.run.dir.join("plan-note.md");
        fs::write(&note, "- theirs\n").expect("queued");
        let set_mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
        };
        let unread = note.clone();
        world.forge.state().before.insert(
            "write_epic_body".to_owned(),
            CallHook(Box::new(move || set_mode(&unread, 0o200))),
        );
        checkpoint_on(&world, &world.run, &super::super::Pace::fake(0)).expect("checkpoint");
        set_mode(&note, 0o600);
        let queued = fs::read_to_string(&note).expect("queued");
        assert!(queued.starts_with("- theirs\n- "), "{queued}");
        assert_eq!(queued.lines().count(), 2, "{queued}");
    }

    /// #9945: two sessions of a user with different `TMPDIR`s share the
    /// default lock directory, which is private. `LAND_LOCKS` still names
    /// another.
    #[test]
    fn the_default_lock_directory_does_not_depend_on_the_temporary_one() {
        use std::os::unix::fs::PermissionsExt as _;
        let world = World::new(ForgeKind::GitHub, names(ForgeKind::GitHub).epic);
        set_test_locks(None);
        let place = || lock_dir(&Run::settings().expect("settings")).expect("locks");
        set_test_var("TMPDIR", "/one");
        let first = place();
        set_test_var("TMPDIR", "/two");
        assert_eq!(place(), first);
        let state = world.scratch().join("home/.local/state/larch");
        assert_eq!(first, state.join("implement-epic/locks"));
        let mode = fs::metadata(&first).expect("made").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        set_test_var("LARCH_IMPLEMENT_EPIC_LAND_LOCKS", "/named");
        assert_eq!(place(), Path::new("/named"));
    }

    /// #9945: a last start that can't be read or is no second is no missing
    /// one: a session issued beside it could be older than the last.
    #[test]
    fn a_start_is_issued_only_after_the_last_one_is_known() {
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        let locks = locks(&world, kind);
        let start = |now| issue_start(&super::super::Pace::fake(0), &locks, "e", "k", now);
        assert_eq!(start(100), Ok(100));
        assert_eq!(start(100), Ok(101));
        let state = world
            .scratch()
            .join("home/.local/state/larch/implement-epic");
        let path = fs::read_dir(&state)
            .expect("state")
            .map(|entry| entry.expect("entry").path().join("last-start"))
            .find(|path| path.exists())
            .expect("last start");
        for refused in unread_stays(&path, || start(50)) {
            let refused = refused.expect_err("refused");
            assert!(refused.contains("last-start"), "{refused}");
        }
        assert_eq!(start(50), Ok(102));
        fs::write(&path, "soon\n").expect("malformed");
        assert!(start(50).expect_err("refused").contains("last-start"));
        assert_eq!(fs::read_to_string(&path).expect("kept"), "soon\n");
    }

    /// Acceptance 7: put back as found after a failure, and when stopped.
    fn put_back(kind: ForgeKind) {
        let loops = Loops::new(kind);
        let a = StandIn::new();
        let earlier = format!("{}\t-\t/gone\tmark\n", gone_pid());
        let locks = loops.locks();
        fs::create_dir_all(locks.looping.parent().expect("dir")).expect("dir");

        // A start that fails after taking the lock: larch's state directory
        // can't be written, so no start time is issued.
        let epic = loops.epic();
        let blocked = loops.world.scratch().join("state-file");
        fs::write(&blocked, "").expect("a file where a directory goes");
        set_test_var("XDG_STATE_HOME", &blocked.display().to_string());
        fs::write(&locks.looping, &earlier).expect("earlier");
        assert!(loops.start("one", a.pid()).is_err());
        assert_eq!(loops.lock(), Some(earlier.clone()));
        fs::remove_file(&locks.looping).expect("none");
        assert!(loops.start("one", a.pid()).is_err());
        assert_eq!(loops.lock(), None);
        set_test_var("XDG_STATE_HOME", "relative");

        // Stopped by a signal while putting its line in: no line of its own.
        fs::write(&locks.looping, &earlier).expect("earlier");
        let stops = StopAt {
            asked: Cell::new(0),
            at: 2,
        };
        assert_eq!(
            loops.start_with(
                "stopped",
                &[
                    ("PROTOCOL", "2".to_owned()),
                    ("LOOP_PID", a.pid().to_string())
                ],
                &stops,
            ),
            Err("stopped while taking the loop's lock: it is put back".to_owned())
        );
        assert_eq!(loops.lock(), Some(earlier));
        assert!(!loops.dir("stopped").exists());

        // A start that fails while another holds the write lock waits, then
        // keeps the other's line.
        let processes = SystemProcesses::new();
        let dir = loops.dir("one");
        let taken = take_loop(
            &super::super::Pace::fake(0),
            &locks,
            &LoopStart {
                epic,
                dir: &dir,
                own: a.pid(),
                processes: &processes,
                stopped: &|| false,
            },
        )
        .expect("taken");
        let other = format!("{}\t-\t/other\tmark-2\n", a.pid());
        fs::write(&locks.looping, &other).expect("another start's line");
        fs::write(
            &locks.write,
            format!("{} loop-start of {epic} -\n", std::process::id()),
        )
        .expect("write lock held");
        let pace = let_go_at(2, locks.write);
        taken.put_back(&pace).expect("put back");
        assert_eq!(pace.now(), 2, "at the first look after");
        assert_eq!(loops.lock(), Some(other));
    }

    #[test]
    fn one_loop_per_epic_on_github() {
        one_loop(ForgeKind::GitHub);
        put_back(ForgeKind::GitHub);
    }

    #[test]
    fn one_loop_per_epic_on_gitlab() {
        one_loop(ForgeKind::GitLab);
        put_back(ForgeKind::GitLab);
    }

    /// Acceptance 8: larch finds the loop's process past the shells; a
    /// malformed setting is refused.
    #[test]
    fn the_loops_process_is_found_past_the_shells() {
        let _starts = larch_unit_test_starts::starting_programs();
        let scripts = tempfile::tempdir().expect("scripts"); // lint-tempfile-dir: ok disposable shell scripts
        let path = |name: &str| scripts.path().join(name);
        fs::write(path("leaf.sh"), "echo $$ > \"$1\"\nexec sleep 120\n").expect("leaf");
        fs::write(path("inner.sh"), "sh \"$2\" \"$1\"\n:\n").expect("inner");
        let pid_file = path("pid");
        let mut outer = std::process::Command::new("sh") // lint-subprocess-via-runner: ok test-only shell chain standing for the Bash tool and scripts/larch.sh
            .arg("-c")
            .arg("bash \"$0\" \"$1\" \"$2\"; :")
            .arg(path("inner.sh"))
            .arg(&pid_file)
            .arg(path("leaf.sh"))
            .spawn()
            .expect("shell chain");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let leaf = loop {
            if let Some(pid) = fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(std::time::Instant::now() < deadline, "no pid");
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        // Let `exec sleep` replace the leaf shell.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let found = find_loop_process(leaf, &SystemProcesses::new());
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(leaf).expect("pid")),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = outer.wait();
        assert_eq!(found, Ok(std::process::id()));

        let loops = Loops::new(ForgeKind::GitHub);
        assert_eq!(
            loops.start_with(
                "x",
                &[("PROTOCOL", "2".to_owned()), ("LOOP_PID", "x".to_owned())],
                &NoStops,
            ),
            Err("LARCH_IMPLEMENT_EPIC_LOOP_PID must be a process id".to_owned())
        );
        assert!(!loops.dir("x").exists());
    }

    /// Acceptance 10: references that differ only by `/` and `-` get two
    /// locks.
    #[test]
    fn epics_differing_by_slash_and_dash_get_two_locks() {
        let pairs = [
            (ForgeKind::GitLab, "acme/x&1", "acme-x&1"),
            (ForgeKind::GitHub, "a/b-c#1", "a-b/c#1"),
        ];
        for (kind, left, right) in pairs {
            let one = epic_lock_name(kind, "host", left);
            assert_ne!(one, epic_lock_name(kind, "host", right));
            assert_eq!(one.len(), "epic-".len() + 64);
            assert!(one.starts_with("epic-"));
        }
        assert_ne!(
            epic_lock_name(ForgeKind::GitHub, "github.com", "a/b#1"),
            epic_lock_name(ForgeKind::GitLab, "github.com", "a/b#1")
        );
        let dir = Path::new("/locks");
        let locks = EpicLocks::new(dir, ForgeKind::GitLab, "host", "acme/x&1");
        let name = epic_lock_name(ForgeKind::GitLab, "host", "acme/x&1");
        assert_eq!(locks.write, dir.join(format!("{name}.write")));
        assert_eq!(locks.looping, dir.join(format!("{name}.loop")));
    }

    /// The processes 7, alive, and 9, gone, judged without `ps`.
    struct Fixed {
        start: &'static str,
        birth: Option<&'static str>,
    }

    impl Processes for Fixed {
        fn alive(&self, pid: u32) -> bool {
            pid != 9
        }

        fn birth(&self, _: u32) -> Option<String> {
            self.birth.map(str::to_owned)
        }

        fn start_time(&self, _: u32) -> Option<String> {
            Some(self.start.to_owned())
        }

        fn parent(&self, _: u32) -> Option<u32> {
            None
        }

        fn name(&self, _: u32) -> Option<String> {
            None
        }
    }

    /// #10178: the time zone changes between writing the lock and reading it.
    #[test]
    fn the_loop_holder_is_judged_by_pid_and_start_in_any_time_zone() {
        use crate::implement_epic_commands::locks::{LoopHolder, loop_holder, loop_line};
        let dir = Path::new("/d");
        let live = LoopHolder::Live {
            pid: 7,
            dir: "/d".to_owned(),
        };
        let born = "darwin:1798668845:7";
        let processes = |start, birth| Fixed { start, birth };
        let here = processes("Wed Dec 30 22:14:05 2026", Some(born));
        let moved = processes("Thu Dec 31 07:14:05 2026", Some(born));
        let newer = loop_line(7, Some(born), dir, "m").expect("line");
        assert_eq!(newer, format!("7\t-\t/d\tstarted {born}\tm\n"));
        let older = "7\tWed Dec 30 22:14:05 2026\t/d\tm\n";
        for line in [&newer, older, "7\t-\t/d\tm\n"] {
            for now in [&here, &moved, &processes("Wed Dec 30 22:14:05 2026", None)] {
                assert_eq!(loop_holder(Some(line), 5, now), live, "{line}");
            }
            assert_eq!(loop_holder(Some(line), 7, &here), LoopHolder::Free);
            let gone = line.replacen('7', "9", 1);
            assert_eq!(loop_holder(Some(&gone), 5, &here), LoopHolder::Free);
        }
        // Another process has the number, born in the same second even.
        let other = processes("Wed Dec 30 22:14:05 2026", Some("darwin:1798668845:8"));
        assert_eq!(loop_holder(Some(&newer), 5, &other), LoopHolder::Free);
        let later = processes("Wed Dec 30 22:16:41 2026", Some("darwin:1798669001:0"));
        assert_eq!(loop_holder(Some(older), 5, &later), LoopHolder::Free);

        assert_eq!(loop_holder(None, 5, &here), LoopHolder::Free);
        assert_eq!(loop_holder(Some("now"), 5, &here), LoopHolder::Unknown);
    }

    /// The machine's own answers: a lock of a living process is held, and the
    /// same lock after its number went to another process is free.
    #[test]
    fn a_loop_lock_holds_the_birth_of_its_process() {
        use crate::implement_epic_commands::locks::{LoopHolder, loop_holder, loop_line};
        let own = std::process::id();
        let processes = SystemProcesses::new();
        let birth = processes.birth(own).expect("a birth");
        let line = loop_line(own, Some(&birth), Path::new("/d"), "m").expect("line");
        let held = |line: &str| loop_holder(Some(line), 1, &processes) != LoopHolder::Free;
        assert!(held(&line), "{line}");
        let (kept, last) = birth.rsplit_once(':').expect("a birth");
        let last: u64 = last.parse().expect("a number");
        let other = format!("{kept}:{}", if last == 0 { 1 } else { last - 1 });
        assert!(!held(&line.replace(&birth, &other)), "{other}");
    }

    /// #10567: only a line with all its cells tells a birth, so none that is cut
    /// or that a tab in a name splits frees a living holder.
    #[test]
    fn a_line_out_of_frame_frees_no_living_loop() {
        use crate::implement_epic_commands::locks::{LoopHolder, loop_holder, loop_line};
        let now = Fixed {
            start: "Wed Dec 30 22:14:05 2026",
            birth: Some("darwin:1798668845:789"),
        };
        let held = |line: &str| {
            matches!(
                loop_holder(Some(line), 5, &now),
                LoopHolder::Live { pid: 7, .. }
            )
        };
        let line = loop_line(7, now.birth, Path::new("/d"), "m").expect("line");
        let dir = line.find("/d").expect("the directory");
        for end in dir..=line.len() {
            assert!(held(&line[..end]), "{:?}", &line[..end]);
        }
        for named in ["/a\tstarted darwin:1:2\t/b", "/a\tstarted darwin:1:2"] {
            let refused = loop_line(7, now.birth, Path::new(named), "m");
            assert!(refused.is_err_and(|why| why.contains("a tab")), "{named}");
            let written = format!("7\t-\t{named}\tstarted darwin:1798668845:789\tm\n");
            assert!(held(&written), "{written}");
        }
        // The one of a process that is gone frees it, as before.
        let other = line.replace("845:789", "845:788");
        assert!(!held(&other));
        assert!(!held(other.trim_end()), "as an account's record is read");
    }

    /// A machine whose signal probe gives this answer for every process.
    struct Answers(nix::Result<()>);

    impl Processes for Answers {
        fn alive(&self, pid: u32) -> bool {
            crate::implement_epic_commands::locks::alive_by(pid, |_| self.0)
        }

        fn birth(&self, _: u32) -> Option<String> {
            None
        }

        fn start_time(&self, _: u32) -> Option<String> {
            None
        }

        fn parent(&self, _: u32) -> Option<u32> {
            None
        }

        fn name(&self, _: u32) -> Option<String> {
            None
        }
    }

    /// #10567: this user may not signal another one's process, which tells that it
    /// lives. Only the answer that there is none frees its lock.
    #[test]
    fn a_holder_that_may_not_be_asked_is_alive() {
        use crate::implement_epic_commands::locks::{LoopHolder, loop_holder};
        use nix::errno::Errno;
        let holder = |answer| loop_holder(Some("7\t-\t/d\tm\n"), 5, &Answers(answer));
        for lives in [Ok(()), Err(Errno::EPERM)] {
            assert!(
                matches!(holder(lives), LoopHolder::Live { pid: 7, .. }),
                "{lives:?}"
            );
        }
        assert_eq!(holder(Err(Errno::ESRCH)), LoopHolder::Free);
    }
}
