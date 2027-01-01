//! The test seam for the jobs an owner leaves running (#9397): a test
//! thread names the bgjob registry root and `stop-jobs`' grace with
//! `set_test_var`, and the process environment is never changed. `wait`
//! reads that registry, and `stop-jobs` stops a job it holds that ignores
//! TERM, after that grace.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod left_jobs_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{
        JobWaitArgs, RecordArgs, StopJobsArgs,
        bindings::{set_test_processes, set_test_var, test_processes},
        replying::{newest_owner_of, record, stop_jobs},
        watching::job_wait,
    };
    use larch_core::{
        TerminateSignal, checked_dir,
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow},
        },
        resolve_run_id, write_entry_at,
    };
    use larch_test_support::{FakeProcessHost, FakeProcesses, OnTerm, fake_registry_entry};
    use std::{
        env, fs,
        path::{Path, PathBuf},
        sync::Arc,
        time::Duration,
    };

    /// A job that [`leave`] left, which ends when the test drops this.
    pub struct Left {
        processes: Arc<FakeProcesses>,
        pid: i32,
    }

    impl Drop for Left {
        fn drop(&mut self) {
            self.processes.end(self.pid);
        }
    }

    /// The processes this thread's jobs run in, from now on if not before.
    pub fn processes() -> Arc<FakeProcesses> {
        test_processes().unwrap_or_else(|| {
            let processes = Arc::new(FakeProcesses::holding_job());
            set_test_processes(Some(processes.clone()));
            processes
        })
    }

    /// A protocol-2 run with `s4` doing, and this thread's registry root
    /// and a stop grace of a fifth of a second set for it alone.
    fn world() -> (World, PathBuf) {
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        let mut s4 = Step::new(
            "s4",
            StepKind::Issue,
            Some(&format!("{}#4", names(kind).app)),
        );
        s4.state = StepState::Doing;
        s4.decided_alone = Some(0);
        world.run.write("protocol", "2\n").expect("protocol");
        world
            .run
            .save_table(&StateTable::new(vec![s4]))
            .expect("table");
        let registry = world.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        (world, registry)
    }

    /// #10074: a successor's brief that was listed but can't be read is an
    /// error, never its predecessor's turn.
    #[test]
    fn a_listed_successor_whose_brief_is_unreadable_is_not_passed_over() {
        let (world, _) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        fs::create_dir_all(&dir).expect("dir");
        fs::write(dir.join("brief-own.md"), "brief\n").expect("brief");
        let listed = |names: &[&str]| {
            let names = names.iter().map(|name| (*name).to_owned()).collect();
            newest_owner_of(names, &dir, "s4")
        };
        assert!(listed(&["brief-own.md"]).is_ok());
        let why = listed(&["brief-own-2.md", "brief-own.md"]).expect_err("unread");
        assert!(why.ends_with("brief-own-2.md: no time"), "{why}");
    }

    /// Leave `job` running under the step directory `dir`, registered in
    /// `registry` as `bgjob start` registers it: it ignores TERM, so only the
    /// KILL after the grace ends it. It runs in this thread's [`processes`],
    /// whose hosts only count their pauses. `tests/implement_epic_stop_jobs.rs`
    /// has the same stops of real processes.
    pub fn leave(dir: &Path, registry: &Path, job: &str) -> Left {
        leave_in(dir, registry, job, &env::current_dir().expect("cwd"))
    }

    /// [`leave`], the job working in `cwd`.
    pub fn leave_in(dir: &Path, registry: &Path, job: &str, cwd: &Path) -> Left {
        leave_running(dir, registry, job, cwd, OnTerm::Ignored)
    }

    /// [`leave_in`], the job answering a TERM with `on_term`.
    pub fn leave_running(
        dir: &Path,
        registry: &Path,
        job: &str,
        cwd: &Path,
        on_term: OnTerm,
    ) -> Left {
        let tmpdir = checked_dir(dir, "tmpdir", true).expect("tmpdir");
        let processes = processes();
        // The kernel names a directory by its real path.
        let cwd = fs::canonicalize(cwd).expect("the job's directory");
        let pid = processes.start(&cwd, on_term);
        register(&tmpdir, registry, job, pid, pid);
        Left { processes, pid }
    }

    /// [`leave`], the job running the `implement-epic` verb `verb`.
    pub fn leave_verb(dir: &Path, registry: &Path, job: &str, verb: &str) -> Left {
        let processes = processes();
        let tmpdir = checked_dir(dir, "tmpdir", true).expect("tmpdir");
        let pid = processes.start(&tmpdir, OnTerm::Ends);
        let mut entry = fake_registry_entry(&tmpdir, &resolve_run_id("", &tmpdir, &tmpdir), job);
        entry.daemon = FakeProcessHost::identity(pid);
        entry.child = FakeProcessHost::identity(pid);
        entry.child_allows_exec = true;
        entry.child.command_signature =
            format!("/larch/larch bgjob start /larch/larch implement-epic {verb} --run run");
        write_entry_at(&entry, Some(registry)).expect("registry row");
        Left { processes, pid }
    }

    /// Register `job` under `dir` with these PIDs of its daemon and its worker.
    fn register(dir: &Path, registry: &Path, job: &str, daemon: i32, worker: i32) {
        let clone = env::current_dir().expect("cwd");
        let mut entry = fake_registry_entry(dir, &resolve_run_id("", dir, &clone), job);
        entry.daemon = FakeProcessHost::identity(daemon);
        entry.child = FakeProcessHost::identity(worker);
        write_entry_at(&entry, Some(registry)).expect("registry row");
    }

    /// `wait` reads the job's row under the thread's registry root: with no
    /// row there it names that root's path.
    #[test]
    fn wait_reads_the_registry_the_test_names() {
        let (world, registry) = world();
        let lines = job_wait(&JobWaitArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            job: "ci".to_owned(),
            transcripts: Some(world.scratch().join("no-transcripts")),
        })
        .expect("wait")
        .lines;
        let root = fs::canonicalize(&registry).expect("registry made");
        let registry_row = format!("REGISTRY={}/", root.display());
        assert!(
            lines
                .iter()
                .any(|line| line == "BGJOB_DIAG=missing-registry")
                && lines.iter().any(|line| line.starts_with(&registry_row)),
            "{lines:?}"
        );
    }

    /// `wait` on a job still running waits the chunk the test thread sets,
    /// not the 150 seconds a real run waits, and says to wait again.
    #[test]
    fn wait_on_a_live_job_waits_the_chunk_the_test_sets() {
        let (world, registry) = world();
        set_test_var("LARCH_IMPLEMENT_EPIC_AWAIT_SECONDS", "7");
        let dir = world.run.step_dir("s4").expect("dir");
        // Its worker has ended, and its daemon is yet to publish the result.
        let dir = checked_dir(&dir, "tmpdir", true).expect("dir");
        let [daemon, worker] = [(); 2].map(|()| processes().start(&dir, OnTerm::Ends));
        processes().end(worker);
        register(&dir, &registry, "ci", daemon, worker);
        let lines = job_wait(&JobWaitArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            job: "ci".to_owned(),
            transcripts: Some(world.scratch().join("no-transcripts")),
        })
        .expect("wait")
        .lines;
        assert!(
            lines.iter().any(|line| line == "running ci 7 s"),
            "{lines:?}"
        );
        assert_eq!(processes().waited(), Duration::from_secs(7));
    }

    /// `stop-jobs` finds the job left in the thread's registry and stops it
    /// with the thread's grace, not the minute a real run waits.
    #[test]
    fn stop_jobs_stops_a_job_in_the_registry_the_test_names_after_its_grace() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let left = leave(&dir, &registry, "ci");
        let lines = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        })
        .expect("stop-jobs")
        .lines;
        assert_eq!(lines, ["stopped s4 ci"]);
        let kills = fs::read_to_string(dir.join("bgjob/ci.kill.log.jsonl")).expect("kill log");
        assert!(kills.contains("SIGKILL"), "TERM was ignored: {kills}");
        let [term, kill] = processes().signals()[..] else {
            panic!("{:?}", processes().signals());
        };
        assert_eq!((term.pgid, term.signal), (left.pid, TerminateSignal::Term));
        assert_eq!((kill.pgid, kill.signal), (left.pid, TerminateSignal::Kill));
        // The grace, and at most two pauses between looks beyond it.
        let (grace, waited) = (Duration::from_millis(50), kill.at.saturating_sub(term.at));
        let most = grace + Duration::from_millis(200);
        assert!((grace..=most).contains(&waited), "{waited:?}");
        assert!(
            world
                .run
                .read("steps/s4/log.md")
                .contains(" note: stopped ci: left running when the session ended")
        );
    }

    /// A process that no test started fails the test, from whatever thread asks
    /// for it: it is no job that has ended.
    #[test]
    #[should_panic(expected = "the fake process table never held 4242")]
    fn a_process_no_test_started_is_not_taken_for_an_ended_one() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        fs::create_dir_all(&dir).expect("dir");
        processes();
        register(&dir, &registry, "ci", 4242, 4242);
        let _ = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        });
    }

    /// Nor does a panic while a job is stopped, on a thread of its own, come out
    /// as a job that gave no answer.
    #[test]
    #[should_panic(expected = "the job's last words")]
    fn a_panic_in_a_jobs_stop_fails_the_test() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let last = OnTerm::EndsAfter(Box::new(|| panic!("the job's last words")));
        let _left = leave_running(&dir, &registry, "ci", Path::new("."), last);
        let _ = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        });
    }

    /// `stop-jobs --step`, run when the session gives up on an owner, logs
    /// its own reason, neither the hand-back's nor the session end's (#9409).
    #[test]
    fn stop_jobs_for_one_step_logs_the_give_up_reason() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let _left = leave(&dir, &registry, "ci");
        let lines = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: Some("s4".to_owned()),
        })
        .expect("stop-jobs")
        .lines;
        assert_eq!(lines, ["stopped s4 ci"]);
        let log = world.run.read("steps/s4/log.md");
        assert!(
            log.contains(" note: stopped ci: left running by an owner the session gave up on"),
            "{log}"
        );
    }

    /// An owner given up on, but not stopped yet, starts another job: the
    /// session end's sweep stops that one alone, with its own reason.
    #[test]
    fn the_sweep_stops_the_job_started_after_the_steps_jobs_were_stopped() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        let stop = |step: Option<&str>| {
            stop_jobs(&StopJobsArgs {
                run: world.run.dir.clone(),
                step: step.map(str::to_owned),
            })
            .expect("stop-jobs")
            .lines
        };
        let _first = leave(&dir, &registry, "green-3");
        assert_eq!(stop(Some("s4")), ["stopped s4 green-3"]);
        // A question holds the step, given up on, until its owner has stopped.
        let held = WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["s4".to_owned()],
            why: "stop s4 own and say when it has stopped".to_owned(),
            since: "2026-01-01T00:00:00Z".to_owned(),
        };
        world.run.save_waiting(&[held]).expect("waiting");
        let later = leave(&dir, &registry, "green-4");
        let before = processes().signals().len();
        assert_eq!(stop(None), ["stopped s4 green-4"]);
        let sent: Vec<_> = processes().signals()[before..]
            .iter()
            .map(|signal| (signal.pgid, signal.signal))
            .collect();
        assert_eq!(
            sent,
            [
                (later.pid, TerminateSignal::Term),
                (later.pid, TerminateSignal::Kill)
            ]
        );
        let kills = fs::read_to_string(dir.join("bgjob/green-4.kill.log.jsonl")).expect("kill log");
        assert!(kills.contains("SIGKILL"), "{kills}");
        let log = world.run.read("steps/s4/log.md");
        for (job, why) in [
            ("green-3", "left running by an owner the session gave up on"),
            ("green-4", "left running when the session ended"),
        ] {
            let note = format!(" note: stopped {job}: ");
            assert_eq!(log.matches(&note).count(), 1, "{log}");
            assert!(log.contains(&format!("{note}{why}")), "{log}");
        }
        assert_eq!(stop(None), Vec::<String>::new());
    }

    /// `record --reply` with a reply out of form and no fixer running stops
    /// the owner's job with its own reason: no hand-back came (#9409).
    #[test]
    fn a_reply_out_of_form_logs_the_no_hand_back_reason() {
        let (world, registry) = world();
        let dir = world.run.step_dir("s4").expect("dir");
        fs::write(dir.join("brief-own.md"), "# Step owner\n").expect("brief");
        let _left = leave(&dir, &registry, "ci");
        let reply = world.scratch().join("reply.txt");
        fs::write(&reply, "I ran out of room.\n").expect("reply");
        let lines = record(&RecordArgs {
            run: world.run.dir.clone(),
            step: "s4".to_owned(),
            reply: Some(reply),
            check: false,
        })
        .expect("record")
        .lines;
        assert!(
            lines.iter().any(|line| line == "stopped s4 ci"),
            "{lines:?}"
        );
        let log = world.run.read("steps/s4/log.md");
        assert!(
            log.contains(
                " note: stopped ci: left running by an owner that returned with no hand-back"
            ),
            "{log}"
        );
        assert!(!log.contains("at the hand-back"), "{log}");
    }

    /// A grace the test sets is checked as the process's would be.
    #[test]
    fn a_malformed_grace_is_refused() {
        let (world, _) = world();
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "soon");
        let Err(refused) = stop_jobs(&StopJobsArgs {
            run: world.run.dir.clone(),
            step: None,
        }) else {
            panic!("a malformed grace was taken");
        };
        assert!(refused.contains("implement-epic stop grace"), "{refused}");
    }
}
