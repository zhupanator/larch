//! A broken session's steps, held until its agents, jobs and hand-backs are
//! accounted for (#9777). What reads no forge is shown on one; the ways to a
//! recorded, a carried and a closing hand-back on both.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod recovering_tests {
    use super::super::{
        World,
        left_jobs::left_jobs_tests::leave,
        lines,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
        names,
    };
    use crate::implement_epic_commands::{
        BriefArgs, ImplementEpicCommand, RecordArgs, RecoverArgs, Run, StepArgs, StepOnlyArgs,
        Verb,
        binding::Pace,
        bindings::set_test_var,
        carrying,
        cleaning::clean_step,
        dispatch, epic_driver,
        ledger::{check_finished, read_pairs},
        looping::record_answer,
        origins::record_report,
        recovering::{admit, of_earlier, recover},
        session_requests::save_operation,
        steps::{self, next},
    };
    use larch_core::implement_epic::{
        advance::{ADVANCE_FILE, Advance, HEADINGS, TRANSFER_FILE, Transfer},
        blocks::write_block,
        forge::{ChangeState, ForgeKind},
        requests::Operation,
        table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow},
        utc_seconds,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What an agent's `.meta.json` and the age of its files say of its end.
    #[derive(Clone, Copy)]
    pub(in super::super) enum Says {
        Ended,
        Working,
        /// No end mark, and quiet for `QUIET_SECONDS`.
        Quiet,
    }

    fn stamp(time: SystemTime) -> jiff::Timestamp {
        jiff::Timestamp::try_from(time).expect("time")
    }

    /// Set when `file` was last written, `seconds` ago.
    pub(in super::super) fn aged(file: &Path, seconds: u64) {
        fs::File::options()
            .write(true)
            .open(file)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(seconds)))
            .expect("age");
    }

    pub(in super::super) fn agent(
        looped: &Loop,
        id: &str,
        description: &str,
        parent: Option<&str>,
        says: Says,
    ) {
        let dir = looped.transcript.with_extension("").join("subagents");
        fs::create_dir_all(&dir).expect("subagents");
        let age = Duration::from_secs(if matches!(says, Says::Quiet) { 900 } else { 0 });
        let meta = serde_json::json!({
            "description": description,
            "parentAgentId": parent,
            "finished": matches!(says, Says::Ended),
        });
        for (name, text) in [
            (format!("agent-{id}.meta.json"), meta.to_string()),
            (
                format!("agent-{id}.jsonl"),
                format!("{{\"timestamp\":\"{}\"}}\n", stamp(SystemTime::now() - age)),
            ),
        ] {
            fs::write(dir.join(&name), text).expect("agent");
            fs::File::options()
                .write(true)
                .open(dir.join(&name))
                .and_then(|file| file.set_modified(SystemTime::now() - age))
                .expect("age");
        }
    }

    /// Start session `n` and make its run, `s1` doing and `s2` to do.
    pub(in super::super) fn session(looped: &Loop, kind: ForgeKind, n: u32) -> Run {
        let id = value(&looped.start(), "id").to_owned();
        let run = Run {
            dir: looped.run(n, &id),
        };
        let mut table = StateTable::new(
            [("s1", StepState::Doing, 2), ("s2", StepState::Todo, 3)]
                .map(|(name, state, issue)| {
                    let issue = format!("{}#{issue}", names(kind).app);
                    let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                    step.state = state;
                    step.decided_alone = Some(0);
                    step
                })
                .into(),
        );
        table.protocol = 2;
        run.save_table(&table).expect("table");
        run
    }

    /// A first session with a run, and its registry of jobs set for this thread.
    pub(in super::super) fn first(kind: ForgeKind) -> (Loop, Run) {
        first_with(kind).0
    }

    /// [`first`], and the session's id.
    fn first_with(kind: ForgeKind) -> ((Loop, Run), String) {
        let looped = Loop::new(kind);
        let registry = looped.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        let run = session(&looped, kind, 1);
        fs::create_dir_all(run.dir.join("steps/s1")).expect("step");
        let id = read_pairs(&run.dir.join("run.tsv"))
            .remove("id")
            .expect("id");
        ((looped, run), id)
    }

    /// End the session under way with no hand-back.
    fn break_off(looped: &Loop) {
        assert!(looped.end()[0].contains("\tbroken\t"));
    }

    /// What `recover` prints, but for the costs (#9791), which have tests of
    /// their own.
    fn recovered(run: &Run, confirmed: Option<&str>) -> Vec<String> {
        let mut printed = lines(recover(&RecoverArgs {
            run: run.dir.clone(),
            confirmed: confirmed.map(str::to_owned),
        }));
        printed.retain(|line| {
            let costs = ["recorded ", "carried unread "];
            let rows = line.starts_with("carried ") && line.ends_with(" sessions");
            !rows && !costs.iter().any(|start| line.starts_with(start))
        });
        printed
    }

    /// What `continuation-read` prints, but for the entries (#9791).
    fn read(run: &Run, file: Option<&Path>) -> Vec<String> {
        let mut printed = lines(carrying::read(&run.dir, file));
        printed.retain(|line| !line.starts_with("entry "));
        printed
    }

    fn step(run: &Run, operation: &str, step: &str) -> Result<(), String> {
        admit(&ImplementEpicCommand::Step(StepArgs {
            run: run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
            answer: None,
        }))
    }

    /// `s1` is held, by a line saying `says`, and `s2` is not.
    fn assert_held(run: &Run, says: &str) {
        let printed = lines(next(run));
        assert!(
            printed
                .iter()
                .any(|line| line.starts_with("recovering s1 session ") && line.contains(says)),
            "{says}: {printed:?}"
        );
        assert!(
            !printed.iter().any(|line| line.starts_with("start s1 ")),
            "{printed:?}"
        );
        assert!(
            printed.iter().any(|line| line == "start s2 issue"),
            "{printed:?}"
        );
        assert_eq!(printed.last().map(String::as_str), Some("go"));
    }

    /// [`assert_held`], and each command that would act on `s1` is refused.
    fn assert_all_held(run: &Run, says: &str) {
        assert_held(run, says);
        for operation in ["start", "review", "merged", "close"] {
            let refused = step(run, operation, "s1").expect_err("held");
            assert!(refused.contains("held for a broken session"), "{refused}");
        }
        step(run, "start", "s2").expect("independent");
        step(run, "give-up", "s1").expect("give-up");
        let kept = super::super::block_on(clean_step(
            &larch_test_support::FakeRunForge::new(ForgeKind::GitHub),
            run,
            "s1",
            &[],
        ))
        .expect("clean");
        assert!(kept[0].starts_with("kept s1 "), "{kept:?}");
    }

    fn assert_free(run: &Run) {
        let printed = lines(next(run));
        assert!(
            printed.iter().any(|line| line == "start s1 issue"),
            "{printed:?}"
        );
        assert!(
            !printed.iter().any(|line| line.starts_with("recovering ")),
            "{printed:?}"
        );
        step(run, "start", "s1").expect("free");
    }

    /// Acceptance 1: a foreign run, a foreign summary or a copy of one, and a
    /// summary `finish` did not write end no loop; the run's own does.
    #[test]
    fn done_needs_the_sessions_own_finished_run() {
        for (kind, cases) in [
            (
                ForgeKind::GitHub,
                &["run", "summary", "form", "copy", "own"][..],
            ),
            // What the forge shows, an open epic, and the end.
            (ForgeKind::GitLab, &["copy", "own"][..]),
        ] {
            let (looped, old) = first(kind);
            let theirs = finished(&old.dir);
            looped.reopen();
            let file = old.dir.join("continue.md");
            fs::write(
                &file,
                "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n",
            )
            .expect("continuation");
            looped.hand_back(1, "next", &old.dir, &file.display().to_string(), "none");
            assert!(looped.end()[0].starts_with("start\t"));
            for (n, case) in (2..).zip(cases) {
                let run = session(&looped, kind, n);
                let own = finished(&run.dir);
                let (named, summary) = match *case {
                    "run" => (&old, &theirs),
                    "summary" => (&run, &theirs),
                    _ => (&run, &own),
                };
                match *case {
                    "form" => fs::write(&own, "All done.\n").expect("summary"),
                    // Well formed, of this epic, and no `finish` closed it.
                    "copy" => {
                        fs::copy(&theirs, &own).expect("copy");
                        looped.reopen();
                    }
                    _ => {}
                }
                let summary = summary.display().to_string();
                looped.hand_back(n, "done", &named.dir, "none", &summary);
                let printed = looped.end();
                let says = match *case {
                    "run" => format!("is not session {n}'s"),
                    "summary" => "done, but the summary is not".to_owned(),
                    "own" => "done".to_owned(),
                    _ => "done, but `finish` did not complete run".to_owned(),
                };
                assert!(printed[0].contains(&says), "{case}: {printed:?}");
                assert_eq!(printed[0] == "done", *case == "own", "{case}");
                assert_eq!(
                    printed.iter().any(|line| line.contains("All done.")),
                    *case == "own"
                );
                looped.reopen();
            }
        }
    }

    /// Acceptance 1: what the run's own files must show for a `done`, as
    /// `loop-end` checks them: the summary itself and no link to another, and
    /// no state missing, step open or row waiting.
    #[test]
    fn a_finished_run_has_its_summary_and_nothing_open() {
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        let open = run.table().expect("table");
        let own = finished(&run.dir);
        let done = run.table().expect("table");
        let check = || check_finished(&run.dir, &own);
        check().expect("finished");
        let unfinished = |case: &str| {
            let why = check().expect_err(case);
            let says = "done, but `finish` did not complete run";
            assert!(why.contains(says), "{case}: {why}");
        };
        run.save_table(&open).expect("table");
        unfinished("step");
        fs::remove_file(run.dir.join("state.tsv")).expect("state");
        unfinished("state");
        run.save_table(&done).expect("table");
        run.write(
            "waiting.tsv",
            "kind\tref\tholds\tsince\twhy\nquestion\tq1\t-\t2026-01-01T00:00:00Z\tWhich?\n",
        )
        .expect("waiting");
        unfinished("waiting");
        run.save_waiting(&[]).expect("waiting");
        check().expect("finished again");
        let other = looped.scratch().join("summary.md");
        fs::rename(&own, &other).expect("summary");
        std::os::unix::fs::symlink(&other, &own).expect("link");
        let why = check().expect_err("link");
        assert!(why.contains("done, but the summary is not"), "{why}");
    }

    /// Behavior 1: a loop of protocol 2 with no `sessions.tsv` checks a `done`
    /// by what a run of its age has.
    #[test]
    fn an_old_loops_done_needs_its_own_finished_run() {
        let kind = ForgeKind::GitHub;
        for case in ["summary", "session", "open", "own"] {
            let (looped, run) = first(kind);
            fs::remove_file(looped.dir().join("sessions.tsv")).expect("ledger");
            fs::write(looped.dir().join("sessions"), "1\n").expect("sessions");
            let mut summary = finished(&run.dir);
            fs::remove_file(run.dir.join("run.tsv")).expect("run.tsv");
            match case {
                "summary" => {
                    let copy = looped.scratch().join("summary.md");
                    fs::copy(&summary, &copy).expect("copy");
                    summary = copy;
                }
                "session" => run.write("session", "7 x\n").expect("session"),
                "open" => looped.reopen(),
                _ => {}
            }
            looped.hand_back(1, "done", &run.dir, "none", &summary.display().to_string());
            let printed = looped.end();
            assert_eq!(printed[0] == "done", case == "own", "{case}: {printed:?}");
            assert_eq!(
                printed.iter().any(|line| line.contains("All done.")),
                case == "own",
                "{case}: {printed:?}"
            );
        }
    }

    /// Acceptance 2: an owner or a fixer at work holds its step alone, also
    /// when its session agent or its owner has ended, until its end is marked.
    #[test]
    fn a_surviving_agent_holds_its_step() {
        let kind = ForgeKind::GitHub;
        for (owner, fixer) in [(Says::Working, Says::Ended), (Says::Ended, Says::Working)] {
            let (looped, _) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), owner);
            agent(&looped, "f", "s1 fix 2", Some("o"), fixer);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_all_held(&run, "running agent-");
            assert!(recovered(&run, None)[0].starts_with("recovering s1 "));
            assert_eq!(run.waiting().expect("waiting"), Vec::<WaitingRow>::new());
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
            assert_eq!(
                recovered(&run, None),
                ["recovered session 1".to_owned(), "recovered".to_owned()]
            );
            assert_free(&run);
        }
    }

    /// Acceptance 2: a job the broken session left holds its step; `recover`
    /// stops it once no agent that may need it is left. A `record` runs as
    /// such a job too (#10045).
    #[test]
    fn a_surviving_job_holds_its_step() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        let registry = looped.scratch().join("registry");
        let jobs = ["landing-1", "record-1"];
        let _jobs = jobs.map(|job| leave(&old.dir.join("steps/s1"), &registry, job));
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let held = || {
            for job in jobs {
                assert_held(&run, &format!("job {job}"));
            }
        };
        held();
        let busy = recovered(&run, None);
        assert!(!busy.iter().any(|line| line.starts_with("stopped ")));
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        held();
        assert_all_held(&run, "job landing-1");
        let mut printed = recovered(&run, None);
        // Each stopped once, before all else.
        let rest = printed.split_off(2);
        printed.sort();
        assert_eq!(printed, jobs.map(|job| format!("stopped s1 {job}")));
        assert!(!rest.iter().any(|line| line.starts_with("stopped ")));
        assert!(rest.ends_with(&["recovered session 1".to_owned(), "recovered".to_owned()]));
        assert_free(&run);
    }

    /// A cancellation ends the work of an earlier session too, which broke off and isn't
    /// settled, and names each agent and job of both: a job of the epic's review, and an
    /// agent with a hand-back and no proof of its end.
    #[test]
    fn a_cancellation_reaches_an_earlier_broken_session() {
        for kind in KINDS {
            let ((looped, old), id) = first_with(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            let step = old.dir.join("steps/s1");
            fs::write(step.join("brief-fix-2.md"), "the brief").expect("brief");
            fs::write(step.join("fixer-2.md"), "the answers\n").expect("hand-back");
            fs::write(old.dir.join("draining"), "first\t5\n").expect("its drain");
            let registry = looped.scratch().join("registry");
            let _landing = leave(&step, &registry, "landing-1");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let review = epic_driver::dir(&run, 1);
            fs::create_dir_all(&review).expect("the review's");
            let job = ("@cycle-1", "grand-review", "grand-review-1");
            save_operation(&review, &Operation::new(&id, job, 0)).expect("operation");
            let _review = leave(&review, &registry, "grand-review-1");

            let ended = looped.end_as(true).expect("loop-end");
            let unread = "`s1 fix 2` has a brief, and no agent of it is read";
            for what in [
                "`s1 own` still at work",
                unread,
                "landing-1: process",
                "grand-review-1",
            ] {
                let named = |it: &&String| it.starts_with("still\t") && it.contains(what);
                assert!(ended.iter().any(|it| named(&it)), "{what}: {ended:?}");
            }
            for run in [&old, &run] {
                assert!(run.exists("cancelled"));
            }
            // The first drain is what the costs tell of.
            assert_eq!(old.read("draining"), "first\t5\n");
        }
    }

    /// Acceptance 3 and 4: a transcript quiet for 15 minutes proves no end,
    /// through a second break too; the operator's recorded answer does.
    #[test]
    fn a_quiet_agent_is_asked_about_and_survives_a_second_break() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "unsure agent-o");
        assert_eq!(recovered(&run, None)[0], "asked q1 s1");
        assert_eq!(recovered(&run, None).len(), 1, "asked once");
        agent(&looped, "s2", "session 2", None, Says::Ended);
        break_off(&looped);

        let run = session(&looped, kind, 3);
        assert_all_held(&run, "session 1 unsure agent-o");
        // Its log is owed to the step, which session 1 still holds.
        assert_eq!(recovered(&run, None)[0], "asked q2 s1");
        let refused = recover(&RecoverArgs {
            run: run.dir.clone(),
            confirmed: Some("q2".to_owned()),
        })
        .map(drop)
        .expect_err("no answer");
        assert!(refused.contains("is not recorded"), "{refused}");
        record_answer(&looped.dir(), "q2", "it has stopped", None, &Pace::fake(0)).expect("answer");
        assert_held(&run, "unsure agent-o");
        let printed = recovered(&run, Some("q2"));
        assert!(printed[0].starts_with("carried 1 "), "{printed:?}");
        assert_eq!(
            printed[1..],
            ["recovered session 1", "recovered session 2", "recovered"]
        );
        assert_eq!(run.waiting().expect("waiting"), Vec::<WaitingRow>::new());
        assert_free(&run);
    }

    /// A session whose agents can't be read holds every step.
    #[test]
    fn an_unread_session_holds_every_step() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let printed = lines(next(&run));
        assert!(
            printed[0].starts_with("recovering s1,s2 session 1 unsure session-1: "),
            "{printed:?}"
        );
        assert_eq!(printed.last().map(String::as_str), Some("wait"));
        step(&run, "start", "s2").expect_err("held");
    }

    /// Behavior 5: a hand-back the broken session never recorded is carried
    /// once its owner has ended, and holds its step until `record` took it.
    #[test]
    fn an_unrecorded_hand_back_holds_its_step_until_recorded() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            hand_back(&old.dir.join("steps/s1"));
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let own = run.dir.join("steps/s1/handback.md");
            recovered(&run, None);
            assert!(!own.exists(), "carried from under a running owner");
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            assert_all_held(&run, "unrecorded handback.md: ahead s1 doing more ");
            assert!(recovered(&run, None)[0].starts_with("carried "));
            assert!(own.is_file());
            step(&run, "start", "s1").expect_err("not recorded");
            step(&run, "review", "s1").expect("record may need it");
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_ne!(recorded, Vec::<String>::new());
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    /// #9828: a step that went on without its owner when its session broke off
    /// goes on in the next one, before its `advance` began and after.
    #[test]
    fn a_step_without_an_owner_goes_on_after_a_break() {
        for (kind, begun) in KINDS
            .into_iter()
            .flat_map(|kind| [false, true].map(|begun| (kind, begun)))
        {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            let n = names(kind);
            let (pr, head) = (format!("{}{}7", n.app, n.change), "a".repeat(40));
            let dir = old.dir.join("steps/s1");
            fs::write(dir.join("brief-own.md"), "b\n").expect("brief");
            aged(&dir.join("brief-own.md"), 1_000);
            let headings = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
            let made = Transfer::new(
                ("run", "s1", "s1 own"),
                vec![(pr.clone(), head.clone(), "main".to_owned())],
                Vec::new(),
                "",
                &headings.concat(),
            )
            .expect("transfer");
            let keep = |name: &str, text: String| fs::write(dir.join(name), text).expect("record");
            keep(TRANSFER_FILE, serde_json::to_string(&made).expect("text"));
            let more = format!(
                "step: s1\nverdict: more\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
            );
            keep("handback.md", more);
            lines(steps::record(&StepOnlyArgs {
                run: old.dir.clone(),
                step: "s1".to_owned(),
            }));
            if begun {
                let cut = Advance::new("1".to_owned(), "advance-1".to_owned(), made);
                keep(ADVANCE_FILE, serde_json::to_string(&cut).expect("text"));
            }
            assert!(lines(next(&old)).contains(&"advance s1".to_owned()));
            // The broken session's checkpoint holds the record.
            fs::write(old.dir.join("epic.md"), "x\n").expect("checkpoint");
            break_off(&looped);

            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].mr = vec![pr];
            table.steps[0].head = vec![head];
            run.save_table(&table).expect("table");
            let printed = recovered(&run, None);
            assert!(printed.contains(&"recovered".to_owned()), "{printed:?}");
            let after = lines(next(&run));
            assert!(after.contains(&"advance s1".to_owned()), "{after:?}");
        }
    }

    /// Two steps may have one issue: its agent holds both back, and works on its own.
    #[test]
    fn an_agent_works_on_its_own_step_of_a_shared_issue() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        let mut table = old.table().expect("table");
        let twin = Step {
            name: "s1b".to_owned(),
            ..table.steps[0].clone()
        };
        table.steps.push(twin);
        old.save_table(&table).expect("table");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        run.save_table(&table).expect("table");
        let left = of_earlier(&run).expect("what is left");
        assert_eq!(left.steps, ["s1", "s1b"].map(str::to_owned).into());
        assert_eq!(left.at_work, [("s1".to_owned(), true)].into());
    }

    fn subagent(looped: &Loop, name: &str) -> PathBuf {
        looped
            .transcript
            .with_extension("")
            .join("subagents")
            .join(name)
    }

    /// Behavior 6: an agent whose metadata, or whose parent's, is missing is
    /// uncertain, as is one the run started and no file shows.
    #[test]
    fn an_agent_with_missing_evidence_holds_its_step() {
        let kind = ForgeKind::GitHub;
        for running in [false, true] {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let step = old.dir.join("steps/s1");
            let says = if running {
                old.write("running", "s1\n").expect("running");
                &["unsure s1/running"][..]
            } else {
                // A fixer whose parent is missing, and the briefs of a second
                // owner and of another fixer.
                agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
                agent(&looped, "f", "s1 fix 2", Some("gone"), Says::Working);
                for brief in ["brief-own-2.md", "brief-fix-1.md"] {
                    fs::write(step.join(brief), "x").expect("brief");
                }
                &[
                    "unsure agent-f",
                    "unsure s1/brief-own-2.md",
                    "unsure s1/brief-fix-1.md",
                ][..]
            };
            break_off(&looped);
            let run = session(&looped, kind, 2);
            for says in says {
                assert_held(&run, says);
            }
            assert_eq!(recovered(&run, None)[0], "asked q1 s1", "{says:?}");
            let printed = answer(&looped, &run, "q1");
            assert!(
                printed.iter().any(|line| line == "recovered session 1"),
                "{printed:?}"
            );
            assert_free(&run);
        }
        // With no `.meta.json` its step is unknown: every step is held.
        let (looped, _) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        fs::remove_file(subagent(&looped, "agent-o.meta.json")).expect("meta");
        break_off(&looped);
        let printed = lines(next(&session(&looped, kind, 2)));
        assert!(
            printed[0].starts_with("recovering s1,s2 session 1 unsure agent-o: "),
            "{printed:?}"
        );
    }

    /// Behavior 3: a `start-run` run again leaves two run directories of the
    /// session, and a job in the first holds its step.
    #[test]
    fn each_run_directory_of_a_session_is_read() {
        let kind = ForgeKind::GitHub;
        let ((looped, old), id) = first_with(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let again = looped.run(1, &id);
        assert_ne!(again, old.dir);
        let registry = looped.scratch().join("registry");
        let _job = leave(&old.dir.join("steps/s1"), &registry, "landing-1");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "job landing-1");
        assert_eq!(recovered(&run, None)[0], "stopped s1 landing-1");
        assert_free(&run);
    }

    /// Behavior 6: a registry, or a registration, that can't be read proves no
    /// job gone; one that names another directory whole is another's.
    #[test]
    fn an_unread_registry_holds_the_steps_of_the_run() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let registry = looped.scratch().join("registry");
        fs::write(&registry, "no directory").expect("registry");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "unsure s1/jobs");
        // It shows nothing at work.
        let left = of_earlier(&run).expect("what is left").at_work;
        assert_eq!(left, [("s1".to_owned(), false)].into());
        fs::remove_file(&registry).expect("registry");
        fs::create_dir_all(&registry).expect("registry");
        fs::write(registry.join("b.env"), "TMPDIR=/gone\n").expect("row");
        fs::write(registry.join("c.env"), "TMPDIR=/gone\r\n").expect("row");
        let row = registry.join("a.env");
        let own = old.dir.join("steps/s1");
        for named in [
            format!("TMPDIR={}\n", own.display()),
            format!("TMPDIR={}\r\n", own.display()),
            "TMPDIR=\n".to_owned(),
            "TMPDIR=gone\n".to_owned(),
            "TMPDIR=/gon".to_owned(),
        ] {
            fs::write(&row, named).expect("row");
            assert_held(&run, "unsure s1/jobs");
        }
        assert_eq!(recovered(&run, None)[0], "asked q1 s1");
        fs::write(&row, "TMPDIR=/gone\n").expect("row");
        // Its entries are listed, and none can be looked at.
        let mode = |mode| {
            fs::set_permissions(&registry, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o400);
        // The superuser reads all.
        if fs::symlink_metadata(&row).is_err() {
            assert_held(&run, "unsure s1/jobs");
        }
        mode(0o700);
        assert_eq!(recovered(&run, None)[0], "recovered session 1");
        assert_free(&run);
    }

    /// Behavior 5: a `script.lock` whose process started after it was taken
    /// has only that number, and holds nothing.
    #[test]
    fn a_reused_pid_holds_no_step() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let lock = old.dir.join("steps/s1/script.lock");
        fs::write(&lock, format!("{} s1 x\n", std::process::id())).expect("lock");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "job script: process ");
        fs::File::options()
            .write(true)
            .open(&lock)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_hours(24)))
            .expect("age");
        assert_eq!(recovered(&run, None)[0], "recovered session 1");
        assert_free(&run);
    }

    /// Behavior 7: a later session's checkpoint doesn't account for a
    /// hand-back it never recorded, whether that session broke or ended.
    #[test]
    fn a_later_checkpoint_keeps_an_unrecorded_hand_back() {
        let kind = ForgeKind::GitHub;
        for broke in [true, false] {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            hand_back(&old.dir.join("steps/s1"));
            break_off(&looped);
            let second = session(&looped, kind, 2);
            recovered(&second, None);
            agent(&looped, "s2", "session 2", None, Says::Ended);
            // Its checkpoint of the other step.
            second.write("epic.md", "Plan.\n").expect("checkpoint");
            if broke {
                break_off(&looped);
            } else {
                let file = second.dir.join("continue.md");
                fs::write(
                    &file,
                    "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n",
                )
                .expect("continuation");
                looped.hand_back(
                    2,
                    "blocked",
                    &second.dir,
                    &file.display().to_string(),
                    "none",
                );
                assert!(looped.end()[0].starts_with("stop\tblocked"));
            }
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            let run = session(&looped, kind, 3);
            run.write("epic-checkpoint", "2999-01-01T00:00:00Z\n")
                .expect("checkpoint");
            assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
            assert!(
                recovered(&run, None)
                    .iter()
                    .any(|line| line.starts_with("carried "))
            );
            assert!(run.dir.join("steps/s1/handback.md").is_file());
            step(&run, "start", "s1").expect_err("not recorded");
        }
    }

    /// Behavior 5: a copy cut short after its list was written still holds the
    /// step; only the file moved aside lets it go.
    #[test]
    fn a_copy_cut_short_is_carried_again() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        hand_back(&old.dir.join("steps/s1"));
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let dir = run.dir.join("steps/s1");
        fs::create_dir_all(&dir).expect("step");
        fs::write(dir.join("carried"), "handback.md\n").expect("carried");
        assert_held(&run, "unrecorded handback.md");
        assert!(recovered(&run, None)[0].starts_with("carried "));
        fs::rename(dir.join("handback.md"), dir.join("handback-changed.md")).expect("aside");
        assert_eq!(recovered(&run, None)[0], "recovered session 1");
        assert_free(&run);
    }

    /// Behavior 5: a hand-back `record` would refuse is kept and named, not
    /// dropped: `step review` may be all it needs.
    #[test]
    fn a_refused_hand_back_holds_its_step() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let dir = old.dir.join("steps/s1");
        hand_back(&dir);
        let text = fs::read_to_string(dir.join("handback.md")).expect("hand-back");
        let text = text
            .replace("verdict: more", "verdict: agreed")
            .replace(
                "mr: -",
                &format!("mr: {}{}9", names(kind).app, names(kind).change),
            )
            .replace("head: -", &format!("head: {}", "a".repeat(40)))
            .replace("next: implement the rest", "next: -");
        fs::write(dir.join("handback.md"), text).expect("hand-back");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "unrecorded handback.md: invalid s1 ");
        let printed = recovered(&run, None);
        assert!(printed[0].starts_with("carried "), "{printed:?}");
        assert!(printed.iter().any(|line| line.contains(": invalid s1 ")));
        step(&run, "review", "s1").expect("record may need it");
        step(&run, "start", "s1").expect_err("not recorded");
    }

    /// Behavior 5: a skill agent's hand-back, finished or not, holds its step
    /// until `skill-record` took it.
    #[test]
    fn a_skill_hand_back_holds_its_step_until_recorded() {
        let kind = ForgeKind::GitHub;
        for finished in ["yes", "no"] {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
            skill_hand_back(&old.dir.join("steps/s1"), finished);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].kind = StepKind::Skill;
            run.save_table(&table).expect("table");
            let says = if finished == "yes" {
                "finished"
            } else {
                "unfinished"
            };
            assert_held(
                &run,
                &format!("unrecorded handback.md: ahead s1 doing {says} "),
            );
            assert!(recovered(&run, None)[0].starts_with("carried "));
            let args = || StepOnlyArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
            };
            admit(&ImplementEpicCommand::SkillRecord(args())).expect("record");
            lines(steps::skill_record(&args()));
            assert_eq!(
                recovered(&run, None)[0],
                "recovered session 1",
                "{finished}"
            );
        }
    }

    /// Behavior 4: no hand-back is recorded, and so no step closed, while an
    /// earlier agent may still act on it.
    #[test]
    fn record_waits_for_the_earlier_agents() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        agent(&looped, "f", "s1 fix 2", Some("o"), Says::Working);
        hand_back(&old.dir.join("steps/s1"));
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let record = |check| {
            admit(&ImplementEpicCommand::Record(RecordArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
                check,
                reply: None,
            }))
        };
        let refused = record(false).expect_err("a fixer at work");
        assert!(refused.contains("running agent-f"), "{refused}");
        record(true).expect("a check records nothing");
        agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
        recovered(&run, None);
        record(false).expect("only the hand-back holds it");
    }

    /// Behavior 4: a step checkpointed as done keeps its clones while an agent
    /// or a job of it may still act, and holds nothing else up.
    #[test]
    fn a_finished_step_is_not_cleaned_from_under_its_agents() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        let registry = looped.scratch().join("registry");
        let _job = leave(&old.dir.join("steps/s1"), &registry, "landing-1");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let mut table = run.table().expect("table");
        table.steps[0].state = StepState::Done;
        run.save_table(&table).expect("table");
        let kept = || {
            super::super::block_on(clean_step(
                &larch_test_support::FakeRunForge::new(kind),
                &run,
                "s1",
                &[],
            ))
            .expect("clean")
        };
        assert!(
            kept()[0].contains("held for a broken session"),
            "{:?}",
            kept()
        );
        assert_eq!(lines(next(&run)).last().map(String::as_str), Some("go"));
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        assert!(kept()[0].contains("job landing-1"), "{:?}", kept());
        assert_eq!(
            recovered(&run, None),
            ["stopped s1 landing-1", "recovered session 1", "recovered"]
        );
        assert!(!kept().iter().any(|line| line.contains("held for")));
    }

    /// Behavior 6: a round's second fixer has its first's description, and is
    /// held for on evidence of its own.
    #[test]
    fn a_replacement_fixer_with_no_files_holds_its_step() {
        let kind = ForgeKind::GitHub;
        for shown in [false, true] {
            let (looped, old) = first(kind);
            let step = old.dir.join("steps/s1");
            for (brief, seconds) in [("brief-fix-2.md", 1000), ("brief-fix-2-2.md", 500)] {
                fs::write(step.join(brief), "x").expect("brief");
                aged(&step.join(brief), seconds);
            }
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
            // The first fixer started before the second's brief.
            let started = stamp(SystemTime::now() - Duration::from_mins(15));
            fs::write(
                subagent(&looped, "agent-f.jsonl"),
                format!("{{\"timestamp\":\"{started}\"}}\n"),
            )
            .expect("transcript");
            if shown {
                agent(&looped, "g", "s1 fix 2", Some("o"), Says::Ended);
            }
            break_off(&looped);
            let run = session(&looped, kind, 2);
            if !shown {
                assert_held(&run, "unsure s1/brief-fix-2-2.md");
                let printed = recovered(&run, None);
                assert_eq!(printed.len(), 3, "the first fixer is read: {printed:?}");
                record_answer(&looped.dir(), "q1", "it has stopped", None, &Pace::fake(0))
                    .expect("answer");
                recovered(&run, Some("q1"));
            }
            recovered(&run, None);
            assert_free(&run);
        }
    }

    /// Behavior 5: two run directories of a session with different hand-backs
    /// for one step give both, the older first.
    #[test]
    fn each_hand_back_of_a_step_is_recorded() {
        let kind = ForgeKind::GitHub;
        let ((looped, old), id) = first_with(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let again = Run {
            dir: looped.run(1, &id),
        };
        again
            .save_table(&old.table().expect("table"))
            .expect("table");
        let again = again.dir.join("steps/s1");
        let first = old.dir.join("steps/s1");
        fs::create_dir_all(&again).expect("step");
        for (dir, next, seconds) in [
            (&first, "implement the first", 20),
            (&again, "implement the second", 10),
        ] {
            hand_back(dir);
            let file = dir.join("handback.md");
            let text = fs::read_to_string(&file).expect("hand-back");
            fs::write(&file, text.replace("implement the rest", next)).expect("hand-back");
            aged(&file, seconds);
        }
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let own = run.dir.join("steps/s1/handback.md");
        for next in ["implement the first", "implement the second"] {
            assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
            for _ in 0..2 {
                recovered(&run, None);
                let text = fs::read_to_string(&own).expect("carried");
                assert!(text.contains(next), "{next}: {text}");
            }
            step(&run, "review", "s1").expect("record may need it");
            lines(steps::record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
            }));
        }
        let records = fs::read_to_string(run.dir.join("steps/s1/recorded.tsv")).expect("lines");
        assert_eq!(
            larch_core::implement_epic::handback::recording::records(&records).len(),
            2
        );
        assert_eq!(recovered(&run, None)[0], "recovered session 1");
        assert_free(&run);
    }

    /// Behavior 5: an older hand-back that would close the step is refused, by
    /// `record` and by `skill-record`, while a newer one of it is unrecorded;
    /// it closes the step once the newer one is moved aside.
    #[test]
    fn a_closing_hand_back_hides_no_other() {
        for (kind, skill) in [
            (ForgeKind::GitHub, false),
            (ForgeKind::GitHub, true),
            (ForgeKind::GitLab, false),
        ] {
            let ((looped, old), id) = first_with(kind);
            let n = names(kind);
            let (issue, pr) = (format!("{}#2", n.app), format!("{}{}12", n.app, n.change));
            merged_change(&looped, &issue, &pr, n.epic);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
            let again = Run {
                dir: looped.run(1, &id),
            };
            let mut table = old.table().expect("table");
            if skill {
                table.steps[0].kind = StepKind::Skill;
            }
            for run in [&old, &again] {
                run.save_table(&table).expect("table");
            }
            let first = old.dir.join("steps/s1");
            let newer = again.dir.join("steps/s1");
            fs::create_dir_all(&newer).expect("step");
            if skill {
                skill_hand_back(&first, "yes");
                skill_hand_back(&newer, "no");
            } else {
                already_done(&first, &pr);
                hand_back(&newer);
            }
            aged(&first.join("handback.md"), 20);
            aged(&newer.join("handback.md"), 10);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            run.save_table(&table).expect("table");
            set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
            assert!(recovered(&run, None)[0].starts_with("carried "));
            let record = || {
                if skill {
                    dispatch(ImplementEpicCommand::SkillRecord(StepOnlyArgs {
                        run: run.dir.clone(),
                        step: "s1".to_owned(),
                    }))
                } else {
                    record_s1(&run)
                }
            };
            let state = || run.table().expect("table").steps[0].state;
            let refused = record().map(drop).expect_err("another is unrecorded");
            let named = newer.join("handback.md");
            assert!(
                refused.contains(&format!("not recorded, {}", named.display())),
                "{refused}"
            );
            assert_eq!(state(), StepState::Doing);
            assert!(looped.world.forge.state().issues[&issue].open);
            assert!(!run.dir.join("steps/s1/recorded.tsv").exists());
            fs::rename(&named, newer.join("handback-changed-1.md")).expect("aside");
            lines(record());
            let end = if skill {
                StepState::Merged
            } else {
                StepState::Done
            };
            assert_eq!(state(), end);
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
        }
    }

    /// Behavior 7: a stopped skill's result an earlier larch recorded and
    /// checkpointed, with no `recorded.tsv` line, is recorded already, so its
    /// question isn't asked again. Evidence out of strict order proves nothing.
    #[test]
    fn an_older_runs_recorded_skill_result_is_not_recorded_again() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
        let mut table = old.table().expect("table");
        table.steps[0].kind = StepKind::Skill;
        old.save_table(&table).expect("table");
        let dir = old.dir.join("steps/s1");
        skill_hand_back(&dir, "yes");
        let file = dir.join("handback.md");
        let text = fs::read_to_string(&file).expect("hand-back");
        fs::write(&file, text.replace("stopped: none", "stopped: tag push")).expect("hand-back");
        aged(&file, 60);
        lines(steps::skill_record(&StepOnlyArgs {
            run: old.dir.clone(),
            step: "s1".to_owned(),
        }));
        assert_eq!(old.waiting().expect("rows").len(), 1);
        // As a larch that wrote no line for a skill step left it.
        fs::remove_file(dir.join("recorded.tsv")).expect("line");
        old.write("epic.md", "Plan.\n").expect("checkpoint");
        let handed = fs::metadata(&file).and_then(|meta| meta.modified());
        let handed = handed.expect("time");
        let rows = fs::read_to_string(dir.join("handbacks.tsv")).expect("ledger");
        // The seconds after the hand-back of the mark and of the checkpoint.
        let evidence = |mark: i64, checkpoint: u64, rows: &str| {
            let marked = utc_seconds(stamp(handed).as_second() + mark);
            fs::write(dir.join("handback-recorded"), format!("{marked}\n")).expect("mark");
            fs::write(dir.join("handbacks.tsv"), rows).expect("ledger");
            fs::File::options()
                .write(true)
                .open(old.dir.join("epic.md"))
                .and_then(|epic| epic.set_modified(handed + Duration::from_secs(checkpoint)))
                .expect("age");
        };
        evidence(30, 50, &rows);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        run.save_table(&table).expect("table");
        let held = || assert_held(&run, "unrecorded handback.md: ahead s1 doing finished ");
        for (mark, checkpoint) in [(0, 50), (50, 50), (30, 15)] {
            evidence(mark, checkpoint, &rows);
            held();
        }
        evidence(30, 50, &rows.replace("tag push", "x"));
        held();
        evidence(30, 50, &rows);
        fs::write(dir.join("carried"), "handback-recorded\n").expect("carried");
        held();
        fs::remove_file(dir.join("carried")).expect("carried");
        let printed = recovered(&run, None);
        assert!(printed[0].starts_with("carried "), "{printed:?}");
        assert_eq!(printed[1], "recovered session 1");
        assert!(!run.dir.join("steps/s1/handback.md").exists());
        assert_eq!(run.waiting().expect("rows"), Vec::<WaitingRow>::new());
    }

    /// Behavior 5: a hand-back moved aside accounts for itself, not for a
    /// later one of the same text.
    #[test]
    fn a_later_hand_back_outlives_an_older_one_moved_aside() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        let dir = old.dir.join("steps/s1");
        hand_back(&dir);
        aged(&dir.join("handback.md"), 60);
        fs::rename(dir.join("handback.md"), dir.join("handback-changed.md")).expect("aside");
        hand_back(&dir);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
        recovered(&run, None);
        let own = run.dir.join("steps/s1");
        fs::rename(own.join("handback.md"), own.join("handback-changed-1.md")).expect("aside");
        assert_eq!(recovered(&run, None)[0], "recovered session 1");
        assert_free(&run);
    }

    fn skill_hand_back(dir: &Path, finished: &str) {
        fs::write(
            dir.join("handback.md"),
            format!("step: s1\nfinished: {finished}\nwaiting for: lane 2\nmerged: none\nwaiting: none\nstopped: none\nissues: none\n"),
        )
        .expect("hand-back");
    }

    /// Behavior 5: a later agent's brief, written in the second of its
    /// hand-back, is no record of it.
    #[test]
    fn a_skill_brief_is_no_record_of_its_own_result() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "k", "s1 skill 2", Some("s"), Says::Ended);
        let mut table = old.table().expect("table");
        table.steps[0].kind = StepKind::Skill;
        old.save_table(&table).expect("table");
        let dir = old.dir.join("steps/s1");
        skill_hand_back(&dir, "yes");
        fs::write(dir.join("brief-skill-2.md"), "x").expect("brief");
        for name in ["brief-skill-2.md", "handback.md"] {
            aged(&dir.join(name), 60);
        }
        // An unrelated checkpoint after both.
        old.write("epic.md", "Plan.\n").expect("checkpoint");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        run.save_table(&table).expect("table");
        assert_held(&run, "unrecorded handback.md: ahead s1 doing finished ");
    }

    /// Behavior 5: once recovery's unfinished skill result is recorded, a
    /// continuation naming the step reports it no more.
    #[test]
    fn a_recorded_skill_result_is_not_ahead_again() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
        skill_hand_back(&old.dir.join("steps/s1"), "no");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let mut table = run.table().expect("table");
        table.steps[0].kind = StepKind::Skill;
        run.save_table(&table).expect("table");
        let file = looped.scratch().join("next.md");
        fs::write(
            &file,
            format!(
                "#### Where the run stands\nx\n#### First\nCarry {}.\n#### Instructions\nx\n",
                old.dir.join("steps/s1").display()
            ),
        )
        .expect("continuation");
        let ahead = || {
            lines(carrying::read(&run.dir, Some(&file)))
                .iter()
                .filter(|line| line.starts_with("ahead s1 "))
                .count()
        };
        recovered(&run, None);
        assert_eq!(ahead(), 1);
        lines(steps::skill_record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
        }));
        assert_eq!(ahead(), 0);
    }

    /// Behavior 4: an `already-done` hand-back in the successor closes nothing
    /// while an earlier fixer works, and closes its issue once it has ended.
    #[test]
    fn an_already_done_hand_back_closes_nothing_under_a_fixer() {
        for kind in KINDS {
            let (looped, _) = first(kind);
            let n = names(kind);
            let (issue, pr) = (format!("{}#2", n.app), format!("{}{}12", n.app, n.change));
            merged_change(&looped, &issue, &pr, n.epic);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Working);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let dir = run.step_dir("s1").expect("step");
            already_done(&dir, &pr);
            set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
            let record = || record_s1(&run);
            let now = || {
                let open = looped.world.forge.state().issues[&issue].open;
                (open, run.table().expect("table").steps[0].state)
            };
            let refused = record().map(drop).expect_err("a fixer at work");
            assert!(refused.contains("running agent-f"), "{refused}");
            assert_eq!(now(), (true, StepState::Doing));
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
            let printed = lines(record());
            assert!(
                printed.contains(&"next already-done".to_owned()),
                "{kind:?}: the step is not already-done"
            );
            assert_eq!(now(), (false, StepState::Done));
        }
    }

    /// Behavior 6: the session watches while the last owner of a session
    /// broken before its first checkpoint is at work; once it is quiet,
    /// `recover` asks, frees nothing, and `next` is `blocked`.
    #[test]
    fn a_question_raised_during_a_watch_blocks_the_session() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        // The drafted successor has nothing else to do.
        let mut table = run.table().expect("table");
        table.steps[1].state = StepState::Done;
        run.save_table(&table).expect("table");
        let verdict = || lines(next(&run)).pop().expect("verdict");
        let watched = recovered(&run, None);
        assert_eq!(watched.len(), 1, "{watched:?}");
        assert_eq!(verdict(), "wait");
        agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
        assert_eq!(recovered(&run, None)[0], "asked q1 s1");
        assert_eq!(verdict(), "blocked");
    }

    fn hand_back(dir: &Path) {
        fs::write(
            dir.join("handback.md"),
            "step: s1\nverdict: more\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: implement the rest\nleft: none\n",
        )
        .expect("hand-back");
    }

    /// An `already-done` hand-back by `pr` in the step directory `dir`.
    fn already_done(dir: &Path, pr: &str) {
        hand_back(dir);
        let file = dir.join("handback.md");
        let text = fs::read_to_string(&file)
            .expect("hand-back")
            .replace("verdict: more", "verdict: already-done")
            .replace("done_by: -", &format!("done_by: {pr}"))
            .replace("next: implement the rest", "next: -");
        fs::write(file, text).expect("hand-back");
    }

    /// The open leaf `issue` of `epic`, and the merged change `pr`.
    fn merged_change(looped: &Loop, issue: &str, pr: &str, epic: &str) {
        let forge = &looped.world.forge;
        forge.add_project(issue.split('#').next().expect("project"));
        forge.add_issue(issue, "Leaf", "A leaf.\n");
        forge.add_change(pr, "done-branch", &"a".repeat(40));
        let mut state = forge.state();
        state.issues.get_mut(issue).expect("issue").parent = Some(epic.to_owned());
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        change.merge_commit = Some("b".repeat(40));
        drop(state);
    }

    fn record_s1(run: &Run) -> Verb {
        dispatch(ImplementEpicCommand::Record(RecordArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
            check: false,
            reply: None,
        }))
    }

    /// The brief of a next owner of `s1`, `--why session`.
    fn next_owner(looped: &Loop, run: &Run) -> String {
        let printed = lines(try_next_owner(looped, run));
        let path = printed[0].strip_prefix("brief ").expect("brief");
        super::super::expanded(&fs::read_to_string(path).expect("file"))
    }

    fn try_next_owner(looped: &Loop, run: &Run) -> Verb {
        let template = looped.scratch().join("owner.md");
        fs::write(&template, "{{description}}: {{start_line}}\n").expect("template");
        let args = BriefArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
            work: None,
            role: "owner".to_owned(),
            template,
            why: Some("session".to_owned()),
            number: None,
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        };
        steps::brief_at(&args, Some("/tmp/x/larch/58.1.0"))
    }

    fn answer(looped: &Loop, run: &Run, reference: &str) -> Vec<String> {
        record_answer(
            &looped.dir(),
            reference,
            "each has stopped",
            None,
            &Pace::fake(0),
        )
        .expect("answer");
        recovered(run, Some(reference))
    }

    /// #10077: a step whose owner left no hand-back has its predecessor's files
    /// and log before a brief can be written for it, and the brief names the
    /// PR's head on the forge and the round those files show.
    #[test]
    fn a_step_with_no_hand_back_gets_its_predecessors_files() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            let pr = format!(
                "{}{}7",
                names(kind).app,
                if kind == ForgeKind::GitHub { "#" } else { "!" }
            );
            let pushed = "c".repeat(40);
            let forge = &looped.world.forge;
            forge.add_project(names(kind).app);
            forge.add_change(&pr, "2-s1", &pushed);
            let dir = old.dir.join("steps/s1");
            fs::create_dir_all(dir.join("round-3")).expect("dir");
            let before =
                "- 2026-01-01T00:00:00Z note: clone /old\n- 2026-01-01T00:00:01Z risk: hard x\n";
            for (name, text) in [
                ("log.md", before),
                ("brief-own.md", "b\n"),
                ("findings-2.md", "f\n"),
                ("answers-2.md", "a\n"),
                ("findings-3.md", "f\n"),
                ("round-3/reserved", "r\n"),
            ] {
                fs::write(dir.join(name), text).expect("file");
                aged(&dir.join(name), 1000);
            }
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].mr = vec![pr.clone()];
            table.steps[0].head = vec!["a".repeat(40)];
            run.save_table(&table).expect("table");
            assert_held(&run, "files ");
            assert_eq!(recovered(&run, None)[0], "asked q1 s1");
            let own = run.dir.join("steps/s1");
            let log = |dir: &Path| fs::read_to_string(dir.join("log.md")).expect("log");
            assert!(log(&own).contains(" ask: q1 "), "written to first");
            let printed = answer(&looped, &run, "q1");
            assert_eq!(
                printed,
                [
                    format!("carried 6 {}", old.dir.display()),
                    "recovered session 1".to_owned(),
                    "recovered".to_owned()
                ]
            );
            let joined = log(&own);
            assert!(joined.starts_with(before), "{joined}");
            assert_eq!(joined.matches(" ask: q1 ").count(), 1, "{joined}");
            assert!(own.join("round-3/reserved").is_file());
            assert_free(&run);
            assert_eq!(
                next_owner(&looped, &run),
                format!(
                    "s1 own 2: In review at round 3 (its kind is unknown), {pr} at {pushed}: continue at that round.\n"
                )
            );
        }
    }

    /// #10077: a first owner that broke off left no PR in the state. Its
    /// successor's brief takes them from the record of the round under way,
    /// here with one reviewer's answer, each at its head on the forge; with no
    /// record it says to look for them.
    #[test]
    fn a_first_owners_successor_is_told_its_prs_and_round() {
        for (kind, state) in [
            (ForgeKind::GitHub, StepState::Doing),
            (ForgeKind::GitHub, StepState::Todo),
            (ForgeKind::GitLab, StepState::Doing),
        ] {
            let (looped, old) = first(kind);
            let n = names(kind);
            let prs = [7, 8].map(|number| format!("{}{}{number}", n.app, n.change));
            let forge = &looped.world.forge;
            forge.add_project(n.app);
            for (pr, head) in prs.iter().zip(["c", "d"]) {
                forge.add_change(pr, "2-s1", &head.repeat(40));
            }
            let line = |pr: &String| {
                let (head, base) = ("a".repeat(40), "b".repeat(40));
                format!(
                    "pr: {pr}\topen\t{head}\t{base}\t{}\t2-s1\tmain\t{base}\t-\n",
                    n.app
                )
            };
            let inputs = format!(
                "step: s1\nround: 1\nrole: review\nsource: -\npanel: codex,opus\nplan: -\npaths: -\nbefore: -\nseverity: held\n{}{}",
                line(&prs[0]),
                line(&prs[1])
            );
            let dir = old.dir.join("steps/s1");
            fs::create_dir_all(dir.join("round-1")).expect("dir");
            for (name, text) in [
                ("inputs-1.md", inputs.as_str()),
                ("findings-1-codex.md", "f\n"),
                ("round-1/reserved", "r\n"),
            ] {
                fs::write(dir.join(name), text).expect("file");
            }
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].state = state;
            run.save_table(&table).expect("table");
            assert!(recovered(&run, None)[0].starts_with("carried 3 "));
            let brief = next_owner(&looped, &run);
            assert!(brief.contains(": In review at round 1"), "{brief}");
            let ends = format!(
                ", {} at {}, {} at {}: continue at that round.\n",
                prs[0],
                "c".repeat(40),
                prs[1],
                "d".repeat(40)
            );
            assert!(brief.ends_with(&ends), "{brief}");
            // A read with no head is no read.
            forge
                .state()
                .changes
                .get_mut(&prs[1])
                .expect("change")
                .head
                .clear();
            let refused = try_next_owner(&looped, &run)
                .map(drop)
                .expect_err("no head");
            assert_eq!(
                refused,
                format!("cannot read {}: the forge gave no head of it", prs[1])
            );
            let own = run.dir.join("steps/s1");
            fs::remove_file(own.join("inputs-1.md")).expect("record");
            for (file, round) in [("findings-1.md", 1), ("answers-1.md", 2)] {
                fs::write(own.join(file), "x\n").expect("file");
                let brief = next_owner(&looped, &run);
                assert!(
                    brief.contains(&format!(": In review at round {round}")),
                    "{brief}"
                );
                assert!(
                    brief.contains(
                        "with no PR recorded: look for an open PR and branch of the issue, then"
                    ),
                    "{brief}"
                );
            }
            // Its brief alone shows that it began.
            for file in ["findings-1.md", "answers-1.md", "findings-1-codex.md"] {
                fs::remove_file(own.join(file)).expect("file");
            }
            fs::remove_dir_all(own.join("round-1")).expect("round");
            let brief = next_owner(&looped, &run);
            assert!(
                brief.contains(": An earlier session left the step under way with no PR recorded"),
                "{brief}"
            );
        }
    }

    /// #10077: two sessions broke off, each with a log that goes on after this
    /// run began: carried one at a time, both stay before the run's own lines.
    #[test]
    fn two_broken_sessions_logs_go_before_the_runs_own_lines() {
        let kind = ForgeKind::GitHub;
        let (looped, one) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        break_off(&looped);
        let two = session(&looped, kind, 2);
        agent(&looped, "s2", "session 2", None, Says::Ended);
        break_off(&looped);
        let run = session(&looped, kind, 3);
        let line = |seconds, text: &str| {
            let time = jiff::Timestamp::now().as_second() + seconds;
            format!("- {} {text}\n", utc_seconds(time))
        };
        let logs = [
            (&one, line(90, "note: one")),
            (&two, line(70, "note: two")),
            (&run, line(50, "ask: q1 s1")),
        ];
        for (of, log) in &logs {
            let dir = of.dir.join("steps/s1");
            fs::create_dir_all(&dir).expect("dir");
            fs::write(dir.join("log.md"), log).expect("log");
        }
        let printed = recovered(&run, None);
        for (line, of) in printed.iter().zip([&one, &two]) {
            assert_eq!(*line, format!("carried 1 {}", of.dir.display()));
        }
        assert_eq!(
            fs::read_to_string(run.dir.join("steps/s1/log.md")).expect("log"),
            format!("{}{}{}", logs[1].1, logs[0].1, logs[2].1)
        );
        assert_free(&run);
    }

    /// #10077: the log of a session that ended, which nothing carries, can't be
    /// read: the files of the one that broke off after it are carried all the
    /// same, by `recover` and by a continuation that names them, whether the
    /// run has a log of the step already or none.
    #[test]
    fn an_unread_log_of_an_ended_session_stops_no_carry() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        for (asked, named) in [(true, false), (false, true)] {
            let (looped, ended) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let shut = ended.dir.join("steps/s1/log.md");
            fs::write(&shut, "- 2026-01-01T00:00:00Z note: a\n").expect("log");
            let naming = |run: &Run| {
                format!(
                    "#### Where the run stands\nx\n#### First\nCarry {}.\n#### Instructions\nx\n",
                    run.dir.join("steps/s1").display()
                )
            };
            ended.write("epic.md", "Plan.\n").expect("checkpoint");
            let file = ended.dir.join("continue.md");
            fs::write(&file, naming(&ended)).expect("continuation");
            let file = file.display().to_string();
            looped.hand_back(1, "blocked", &ended.dir, &file, "none");
            let end = looped.end();
            assert!(end[0].starts_with("stop\tblocked"), "{end:?}");
            let broken = session(&looped, kind, 2);
            agent(&looped, "s2", "session 2", None, Says::Ended);
            let theirs = "- 2026-01-02T00:00:00Z note: b\n";
            let dir = broken.dir.join("steps/s1");
            fs::create_dir_all(&dir).expect("dir");
            fs::write(dir.join("log.md"), theirs).expect("log");
            break_off(&looped);
            let run = session(&looped, kind, 3);
            let log = run.dir.join("steps/s1/log.md");
            let own = if asked {
                format!("- {} ask: q1 s1\n", stamp(SystemTime::now()))
            } else {
                String::new()
            };
            if asked {
                fs::create_dir_all(log.parent().expect("step")).expect("dir");
                fs::write(&log, &own).expect("log");
            }
            fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).expect("mode");
            let carried = format!("carried 1 {}", broken.dir.display());
            if named {
                let file = looped.scratch().join("next.md");
                fs::write(&file, naming(&broken)).expect("continuation");
                assert_eq!(lines(carrying::read(&run.dir, Some(&file)))[1], carried);
            } else {
                assert_eq!(
                    recovered(&run, None),
                    [carried.as_str(), "recovered session 2", "recovered"]
                );
                assert_free(&run);
            }
            assert_eq!(
                fs::read_to_string(&log).expect("log"),
                format!("{theirs}{own}")
            );
        }
    }

    /// #10077: with the directory above the steps' unread, or one of its
    /// entries, no step is known free: recovery says so and settles nothing.
    #[test]
    fn an_unread_steps_directory_stops_the_recovery() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        for shut in [0o300, 0o600] {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let steps = old.dir.join("steps");
            fs::write(steps.join("s1/findings-1.md"), "f\n").expect("file");
            let mode = |mode| {
                fs::set_permissions(&steps, fs::Permissions::from_mode(mode)).expect("mode");
            };
            mode(shut);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            if fs::read_dir(&steps).is_ok() && fs::metadata(steps.join("s1")).is_ok() {
                mode(0o700);
                continue; // The superuser reads all.
            }
            let args = RecoverArgs {
                run: run.dir.clone(),
                confirmed: None,
            };
            let path = steps.display().to_string();
            for refused in [next(&run).map(drop), recover(&args).map(drop)] {
                let why = refused.expect_err("unread");
                assert!(why.starts_with(&path), "{why}");
            }
            step(&run, "start", "s1").expect_err("not known free");
            mode(0o700);
            assert_held(&run, "files ");
            assert!(recovered(&run, None)[0].starts_with("carried 1 "));
            assert!(run.dir.join("steps/s1/findings-1.md").is_file());
            assert_free(&run);
        }
    }

    /// #10077: a step directory that can't be read, or one in it, may have
    /// files: the step stays held, alone, until they are carried.
    #[test]
    fn an_unread_step_directory_holds_its_step() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        for inner in [false, true] {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let step = old.dir.join("steps/s1");
            let sub = step.join("round-1");
            fs::create_dir_all(&sub).expect("dir");
            fs::write(sub.join("reserved"), "r\n").expect("file");
            let shut = if inner { &sub } else { &step };
            let mode = |mode| {
                fs::set_permissions(shut, fs::Permissions::from_mode(mode)).expect("mode");
            };
            mode(0o300);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            if fs::read_dir(shut).is_ok() {
                mode(0o700);
                continue; // The superuser reads all.
            }
            assert_held(&run, "files ");
            let printed = recovered(&run, None);
            assert!(printed[0].starts_with("uncarried s1 "), "{printed:?}");
            assert_held(&run, "files ");
            mode(0o700);
            assert!(recovered(&run, None)[0].starts_with("carried 1 "));
            assert!(run.dir.join("steps/s1/round-1/reserved").is_file());
            assert_free(&run);
        }
    }

    /// #10077: a `start-run` run again after a `recover` makes a directory
    /// with none of the files the first one took: it takes them from there,
    /// and so does a third from the second.
    #[test]
    fn a_further_run_of_the_session_takes_the_files_over() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        fs::write(old.dir.join("steps/s1/findings-1.md"), "f\n").expect("file");
        break_off(&looped);
        let mut run = session(&looped, kind, 2);
        let table = run.table().expect("table");
        assert!(recovered(&run, None)[0].starts_with("carried 1 "));
        let id = read_pairs(&run.dir.join("run.tsv"))
            .remove("id")
            .expect("id");
        for further in 1..=2 {
            let before = run;
            run = Run {
                dir: looped.run(2, &id),
            };
            // Each is made in a later second than the one before.
            let file = run.dir.join("run.tsv");
            let started = stamp(SystemTime::now() + Duration::from_mins(further));
            let text: String = fs::read_to_string(&file)
                .expect("run.tsv")
                .lines()
                .map(|line| match line.strip_prefix("started\t") {
                    Some(_) => format!("started\t{started}\n"),
                    None => format!("{line}\n"),
                })
                .collect();
            fs::write(&file, text).expect("run.tsv");
            run.save_table(&table).expect("table");
            assert_held(&run, "session 2 files ");
            assert_free(&before);
            assert!(recovered(&run, None)[0].starts_with("carried 1 "));
            assert!(run.dir.join("steps/s1/findings-1.md").is_file());
            assert_free(&run);
            assert_eq!(recovered(&run, None), ["recovered"]);
        }
        // What the session's runs have goes on to the next session.
        agent(&looped, "s2", "session 2", None, Says::Ended);
        break_off(&looped);
        let run = session(&looped, kind, 3);
        assert_held(&run, "session 2 files ");
        recovered(&run, None);
        assert!(run.dir.join("steps/s1/findings-1.md").is_file());
        assert_free(&run);
    }

    /// #10077: a question whose agents hold one of its steps no longer is
    /// settled, and the rest asked about anew, unless its answer is recorded:
    /// `--confirmed` still takes that one.
    #[test]
    fn a_question_is_asked_anew_once_one_of_its_steps_is_free() {
        let kind = ForgeKind::GitHub;
        for answered in [false, true] {
            let (looped, _) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
            agent(&looped, "p", "s2 own", Some("s"), Says::Quiet);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_eq!(recovered(&run, None)[0], "asked q1 s1,s2");
            if answered {
                record_answer(&looped.dir(), "q1", "both stopped", None, &Pace::fake(0))
                    .expect("answer");
            }
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            let printed = recovered(&run, None);
            let asked = run.waiting().expect("waiting");
            assert_eq!(asked.len(), 1, "{asked:?}");
            if answered {
                assert_eq!(asked[0].reference, "q1");
                assert!(!printed.iter().any(|line| line.starts_with("asked ")));
                recovered(&run, Some("q1"));
            } else {
                assert_eq!(printed[0], "asked q2 s2");
                assert_eq!(asked[0].reference, "q2");
                assert_eq!(asked[0].holds, ["s2"]);
                assert!(asked[0].why.contains("(agent-p)"), "{asked:?}");
                assert!(!asked[0].why.contains("(agent-o)"), "{asked:?}");
                answer(&looped, &run, "q2");
            }
            assert_eq!(run.waiting().expect("waiting"), Vec::<WaitingRow>::new());
            assert_free(&run);
        }
    }

    /// #10077: the files are carried with no question to answer too, and once:
    /// a second break carries them on from the run that has them.
    #[test]
    fn the_files_of_an_ended_owner_are_carried_through_a_second_break() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        fs::write(old.dir.join("steps/s1/findings-1.md"), "f\n").expect("file");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert_all_held(&run, "files ");
        assert!(recovered(&run, None)[0].starts_with("carried 1 "));
        let own = run.dir.join("steps/s1");
        fs::write(own.join("answers-1.md"), "a\n").expect("file");
        assert_free(&run);
        agent(&looped, "s2", "session 2", None, Says::Ended);
        break_off(&looped);
        let run = session(&looped, kind, 3);
        assert_held(&run, "session 2 files ");
        assert!(recovered(&run, None)[0].starts_with("carried 2 "));
        assert_free(&run);
        assert!(run.dir.join("steps/s1/answers-1.md").is_file());
    }

    /// #10077: one break asks one question of its session agent and its owner,
    /// whose brief is no second one, though the owner's transcript begins with
    /// an older entry copied from the main conversation.
    #[test]
    fn one_break_asks_one_question() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        let brief = old.dir.join("steps/s1/brief-own.md");
        fs::write(&brief, "b\n").expect("brief");
        aged(&brief, 1000);
        agent(&looped, "s", "session 1", None, Says::Quiet);
        agent(&looped, "o", "s1 own", Some("s"), Says::Working);
        let transcript = subagent(&looped, "agent-o.jsonl");
        fs::write(
            &transcript,
            format!(
                "{{\"type\":\"attachment\",\"timestamp\":\"2026-01-01T00:00:00Z\"}}\n{{\"type\":\"user\",\"timestamp\":\"{}\"}}\n",
                stamp(SystemTime::now())
            ),
        )
        .expect("transcript");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let printed = recovered(&run, None);
        assert!(
            !printed
                .iter()
                .any(|line| line.starts_with("asked ") || line.contains("brief-own")),
            "the owner may have stopped with its session: {printed:?}"
        );
        assert_eq!(lines(next(&run)).last().map(String::as_str), Some("wait"));
        // The owner is quiet for as long too.
        aged(&transcript, 900);
        aged(&subagent(&looped, "agent-o.meta.json"), 900);
        assert_eq!(recovered(&run, None)[0], "asked q1 s1,s2");
        let asked = run.waiting().expect("waiting");
        assert_eq!(asked.len(), 1, "{asked:?}");
        for who in ["(agent-s)", "(agent-o)"] {
            assert!(asked[0].why.contains(who), "{asked:?}");
        }
        assert_eq!(
            answer(&looped, &run, "q1").last().map(String::as_str),
            Some("recovered")
        );
        assert_free(&run);
    }

    /// #10077: an agent still at work once the run is older than a stopped
    /// one's files can look is no reason to put off the question about another.
    #[test]
    fn an_agent_that_outlives_the_break_puts_off_no_question() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
        agent(&looped, "p", "s2 own", Some("s"), Says::Working);
        break_off(&looped);
        let run = session(&looped, kind, 2);
        assert!(!recovered(&run, None)[0].starts_with("asked "));
        let old = stamp(SystemTime::now() - Duration::from_secs(901));
        let file = run.dir.join("run.tsv");
        let text: String = fs::read_to_string(&file)
            .expect("run.tsv")
            .lines()
            .map(|line| match line.strip_prefix("started\t") {
                Some(_) => format!("started\t{old}\n"),
                None => format!("{line}\n"),
            })
            .collect();
        fs::write(&file, text).expect("run.tsv");
        assert_eq!(recovered(&run, None)[0], "asked q1 s1");
    }

    /// #10076: a whole run directory that can't be read may be the broken
    /// session's: no step is known free, and nothing is settled.
    #[test]
    fn an_unread_run_directory_stops_the_recovery() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        fs::write(old.dir.join("steps/s1/findings-1.md"), "f\n").expect("file");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let mode = |mode| {
            fs::set_permissions(&old.dir, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o600);
        if fs::read(old.dir.join("run.tsv")).is_ok() {
            mode(0o700);
            return; // The superuser reads all.
        }
        let args = RecoverArgs {
            run: run.dir.clone(),
            confirmed: None,
        };
        let refused = [
            next(&run).map(drop),
            recover(&args).map(drop),
            step(&run, "start", "s1"),
        ];
        mode(0o700);
        let file = old.dir.join("run.tsv").display().to_string();
        for refused in refused {
            let why = refused.expect_err("unread");
            assert!(why.contains(&file), "{why}");
        }
        // The costs of the session, whose work had ended, are all that is.
        let settled = fs::read_to_string(looped.dir().join("recovered.tsv")).expect("settled");
        assert!(
            settled.lines().all(|line| line.contains("\tcosts\t")),
            "{settled}"
        );
        assert_held(&run, "files ");
        assert!(recovered(&run, None)[0].starts_with("carried 1 "));
        assert_free(&run);
    }

    /// #10076: a file of the broken session that is older than this run's own
    /// is not carried, and a line says so; one with the same bytes has none.
    #[test]
    fn a_file_older_than_the_runs_own_is_named() {
        let kind = ForgeKind::GitHub;
        let (looped, old) = first(kind);
        agent(&looped, "s", "session 1", None, Says::Ended);
        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
        let theirs = old.dir.join("steps/s1");
        break_off(&looped);
        let run = session(&looped, kind, 2);
        let own = run.dir.join("steps/s1");
        fs::create_dir_all(&own).expect("step");
        for (name, text) in [("findings-1.md", "old\n"), ("triage-1.md", "same\n")] {
            fs::write(theirs.join(name), text).expect("file");
            aged(&theirs.join(name), 1000);
        }
        fs::write(own.join("findings-1.md"), "new\n").expect("file");
        fs::write(own.join("triage-1.md"), "same\n").expect("file");
        assert_eq!(
            recovered(&run, None),
            [
                format!("carried 0 {}", old.dir.display()),
                format!("kept s1/findings-1.md {}", old.dir.display()),
                "recovered session 1".to_owned(),
                "recovered".to_owned(),
            ]
        );
        let text = fs::read_to_string(own.join("findings-1.md")).expect("file");
        assert_eq!(text, "new\n");
        assert_eq!(recovered(&run, None), ["recovered"]);
    }

    fn says(first: &str) -> String {
        format!(
            "#### Where the run stands\nUnder way.\n#### First\n{first}\n#### Instructions\nnone.\n"
        )
    }

    /// Write `text` as the epic's continuation block, as a checkpoint does.
    fn on_epic(looped: &Loop, kind: ForgeKind, text: &str) {
        let mut state = looped.world.forge.state();
        let body = &mut state.issues.get_mut(names(kind).epic).expect("epic").body;
        *body = write_block(body, "continuation", Some(text)).expect("block");
        drop(state);
    }

    /// #10076: an epic's continuation that the newest broken session had read
    /// already is older than that session: the successor is told so, and gets
    /// that session's run and the continuation it started from, through a break
    /// that left no run too. One written since is read as it is.
    #[test]
    fn a_continuation_older_than_the_broken_session_is_replaced() {
        let kind = ForgeKind::GitHub;
        let (looped, _) = first(kind);
        on_epic(&looped, kind, &says("Of the epic."));
        break_off(&looped);
        let old = session(&looped, kind, 2);
        // The run of session 1 read no continuation: the epic's is newer.
        let printed = read(&old, None);
        assert_eq!(printed.len(), 1, "{printed:?}");
        let file = looped.scratch().join("given.md");
        fs::write(&file, says("Of its own.")).expect("file");
        read(&old, Some(&file));
        break_off(&looped);
        looped.start();
        break_off(&looped);
        let run = session(&looped, kind, 4);
        for _ in 0..2 {
            assert_eq!(
                read(&run, None),
                [
                    format!("continuation {}/continued.md", run.dir.display()),
                    format!(
                        "stale session 2 run {} continuation {0}/continued.md",
                        old.dir.display()
                    ),
                ]
            );
            let given = fs::read_to_string(run.dir.join("continued.md")).expect("continued");
            assert_eq!(given, says("Of its own."));
        }
        // This one breaks off once its checkpoint wrote the epic's anew.
        on_epic(&looped, kind, &says("Newer."));
        break_off(&looped);
        let run = session(&looped, kind, 5);
        assert_eq!(read(&run, None).len(), 1);
        let given = fs::read_to_string(run.dir.join("continued.md")).expect("continued");
        assert_eq!(given.trim(), says("Newer.").trim());
    }

    /// Start a session given `file`, with a run when `n` numbers it, and
    /// break it off once the file is gone.
    fn given_and_gone(looped: &Loop, file: &Path, n: Option<u32>) -> Option<PathBuf> {
        fs::write(file, says("Of a lost file.")).expect("file");
        let printed = looped
            .start_limited(&looped.scratch(), Some("2"), &[], Some(file), None)
            .expect("loop-start");
        let run = n.map(|n| looped.run(n, value(&printed, "id")));
        fs::remove_file(file).expect("gone");
        break_off(looped);
        run
    }

    /// #10076: the file a broken session started from is gone, and the session
    /// had copied it nowhere: the line says so, with a run or without, with a
    /// continuation of the epic or without, and no earlier session's file
    /// stands in for it.
    #[test]
    fn a_starting_continuation_that_is_gone_is_told_as_lost() {
        let kind = ForgeKind::GitHub;
        for (with_run, epics) in [(true, true), (false, false)] {
            let (looped, _) = first(kind);
            break_off(&looped);
            if epics {
                on_epic(&looped, kind, &says("Of the epic."));
            }
            let earlier = looped.scratch().join("earlier.md");
            fs::write(&earlier, says("Of an earlier session.")).expect("file");
            let old = session(&looped, kind, 2);
            lines(carrying::read(&old.dir, Some(&earlier)));
            break_off(&looped);
            let gone = looped.scratch().join("gone.md");
            let lost = given_and_gone(&looped, &gone, with_run.then_some(3));
            let run = session(&looped, kind, 4);
            let own = run.dir.join("continued.md");
            assert_eq!(
                read(&run, None),
                [
                    if epics {
                        format!("continuation {}", own.display())
                    } else {
                        "continuation none".to_owned()
                    },
                    format!(
                        "stale session 3 run {} continuation lost {}",
                        lost.map_or_else(|| "none".to_owned(), |run| run.display().to_string()),
                        gone.display()
                    ),
                ]
            );
            assert_eq!(own.exists(), epics);
            if epics {
                let read = fs::read_to_string(&own).expect("continued");
                assert_eq!(read.trim(), says("Of the epic.").trim());
                // It is older than what the lost one's session did (#9791).
                let printed = lines(carrying::read(&run.dir, None));
                assert!(printed.iter().any(|line| line.contains(" unsure ")));
                assert!(!printed.iter().any(|line| line.contains(" owed ")));
            }
        }
    }

    /// #10076: a starting continuation that is there and can't be read, the
    /// run's copy or the file given, fails the read, which names it.
    #[test]
    fn a_starting_continuation_that_cannot_be_read_is_named() {
        let kind = ForgeKind::GitHub;
        for copied in [true, false] {
            let (looped, _) = first(kind);
            break_off(&looped);
            on_epic(&looped, kind, &says("Of the epic."));
            let given = looped.scratch().join("given.md");
            let old = given_and_gone(&looped, &given, Some(2)).expect("run");
            let file = if copied {
                old.join("continued.md")
            } else {
                given
            };
            // A link to itself: there, and no metadata to be had.
            std::os::unix::fs::symlink(&file, &file).expect("link");
            let run = session(&looped, kind, 3);
            let why = carrying::read(&run.dir, None)
                .map(drop)
                .expect_err("unread");
            assert!(why.contains(&file.display().to_string()), "{why}");
            assert!(!run.dir.join("continued.md").exists());
            // One given by name needs no older one (#9791).
            let whole = looped.scratch().join("whole.md");
            fs::write(&whole, says("Of a whole file.")).expect("file");
            lines(carrying::read(&run.dir, Some(&whole)));
        }
    }

    /// #10076: while the run of the session under way can't be read, an
    /// answer, a report and the session's end each fail and name it, and
    /// nothing is written; once it can, its question is kept.
    #[test]
    fn an_unread_run_fails_the_answer_the_report_and_the_end() {
        use std::os::unix::fs::PermissionsExt as _;
        let kind = ForgeKind::GitHub;
        let (looped, run) = first(kind);
        run.save_waiting(&[WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["s1".to_owned()],
            since: "2026-01-01T00:00:00Z".to_owned(),
            why: "Go on?".to_owned(),
        }])
        .expect("waiting");
        let mode = |mode| {
            fs::set_permissions(&run.dir, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o600);
        if fs::read(run.dir.join("run.tsv")).is_ok() {
            mode(0o700);
            return; // The superuser reads all.
        }
        let (dir, pace) = (looped.dir(), Pace::fake(0));
        let sessions = || fs::read_to_string(dir.join("sessions.tsv")).expect("ledger");
        let before = sessions();
        let refused = [
            record_answer(&dir, "q1", "Yes.", None, &pace).map(drop),
            record_report(&dir, "a", "A report.", looped.root(), &pace).map(drop),
            looped.end_as(false).map(drop),
        ];
        mode(0o700);
        let file = run.dir.join("run.tsv").display().to_string();
        for refused in refused {
            let why = refused.expect_err("unread");
            assert!(why.contains(&file), "{why}");
        }
        assert_eq!(sessions(), before);
        for name in ["asked.tsv", "answers.md", "answered.tsv", "reports.tsv"] {
            assert!(!dir.join(name).exists(), "{name}");
        }
        record_answer(&dir, "q1", "Yes.", None, &pace).expect("answer");
        break_off(&looped);
        let kept = |name: &str| fs::read_to_string(dir.join(name)).expect(name);
        assert!(kept("asked.tsv").contains("Go on?"));
        assert!(kept("answers.md").contains("Yes."));
    }

    /// A run that is no loop's has no earlier session to hold a step for.
    #[test]
    fn a_run_of_no_loop_holds_nothing() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            world.run.write("protocol", "2\n").expect("protocol");
            assert_eq!(recovered(&world.run, None), ["recovered"]);
        }
    }
}
