//! A scripted host and the owners it starts (#9739), driven by the `session`
//! command alone on both fake forges: each action is answered as the host would
//! answer it, and what an agent does meanwhile is played by the test.
#[cfg(test)]
pub(in crate::implement_epic_commands) mod session_command_tests {
    use super::super::{
        left_jobs::left_jobs_tests::{Left, leave},
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        recovering::recovering_tests::{Says, agent, first},
        red_epic::red_epic_tests::DefaultBranch,
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, Run, StartRunArgs, Verb, answering,
        approvals::set_test_lift,
        binding::{Pace, set_test_forge},
        bindings::{
            TEST_NEWEST_PROTOCOL, bgjob_registry_root, set_test_env, set_test_var, test_env,
        },
        checkpoint::start_run,
        dispatch, epic_driver,
        locks::set_test_locks,
        outcomes,
        owed_checks::keep_red,
        progress,
        red_main::TEST_NOW,
        replying::modified,
        session_command::{Ports, repairs_nothing, session_at},
        session_requests::{dir_of, operation_of, reported, requests_of, save},
        steps,
    };
    use crate::red_main_commands::TEST_REPAIRS;
    use clap::Parser;
    use larch_core::implement_epic::{
        advance::{HEADINGS, TRANSFER_FILE, Transfer},
        forge::{Branch, ForgeKind},
        grand_driver::key_in,
        handback::recording::{RecordLine, digest, last_record},
        operator_answers::ANSWERED_HEADER_60,
        phases::Phase,
        requests::{Cause, How, Request, owner_of},
        settings::Settings,
        split::split_note,
        table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow},
    };
    use larch_core::{ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID};
    use larch_test_support::FAKE_DAEMON_PID;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
        sync::Arc,
        time::{Duration, SystemTime},
    };

    pub(in crate::implement_epic_commands) const KINDS: [ForgeKind; 2] =
        [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// The repository, whose templates the briefs are filled from.
    pub(in crate::implement_epic_commands) fn root() -> String {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        fs::canonicalize(here).expect("root").display().to_string()
    }

    /// Do `verb` as the installation at `root` does.
    fn acted(root: &str, verb: ImplementEpicCommand) -> Verb {
        match verb {
            ImplementEpicCommand::Brief(args) => steps::brief_at(&args, Some(root)),
            verb => dispatch(verb),
        }
    }

    /// What larch's own parser makes of `words`.
    pub(in crate::implement_epic_commands) fn parsed(words: &[&str]) -> ImplementEpicCommand {
        let words = std::iter::once("implement-epic").chain(words.iter().copied());
        Line::try_parse_from(words).expect("a verb").verb
    }

    pub(in crate::implement_epic_commands) fn verb(words: &[&str]) -> Verb {
        acted(&root(), parsed(words))
    }

    /// The jobs the command started, each with its words, and those that live.
    #[derive(Default)]
    struct Jobs {
        started: Vec<(String, Vec<String>)>,
        live: Vec<(String, Left)>,
    }

    type Plays = Box<dyn Fn(&[String]) -> Option<i32>>;

    /// The host of a session: it makes the calls that the command asks for.
    pub(in crate::implement_epic_commands) struct Host {
        pub looped: Rc<Loop>,
        pub run: Run,
        jobs: Rc<RefCell<Jobs>>,
        pub settings: Settings,
        /// The installation that the session runs: the repository, or a package of it.
        pub root: String,
        /// Does what a started job would, at once: its exit code. `None` leaves it live.
        pub plays: Option<Plays>,
        /// The actions given, as `<kind> <name>`.
        given: RefCell<Vec<String>>,
        /// The thread's settings when it was made.
        pub env: BTreeMap<String, String>,
        /// The lines that `next` has first, as of a red default branch.
        pub first: RefCell<Vec<String>>,
        /// What the next move of a step, and the next start of a job, fail with.
        pub no_move: RefCell<Option<&'static str>>,
        no_job: RefCell<Option<&'static str>>,
        /// The operator cancels right after the next move of a step.
        cancels: Cell<bool>,
        /// What each next checkpoint fails with, if it does.
        pub no_checkpoints: RefCell<Vec<Option<&'static str>>>,
    }

    /// A project on the fake forge, with the branch that a first start reads.
    fn project(looped: &Loop, name: &str) {
        looped.world.forge.add_project(name);
        let branch = Branch {
            head: "b".repeat(40),
            protected: false,
            default: true,
        };
        let main = format!("{name}:main");
        looped.world.forge.state().branches.insert(main, branch);
    }

    impl Host {
        /// A host whose first session has `steps`, each with its blockers.
        pub fn new(kind: ForgeKind, steps: &[(&str, &str)]) -> Self {
            Self::limited(kind, steps, None)
        }

        /// [`Self::new`] of a run that may start `limit` steps.
        fn limited(kind: ForgeKind, steps: &[(&str, &str)], limit: Option<&str>) -> Self {
            let looped = Rc::new(Loop::new(kind));
            Self::plugin(&looped);
            let n = names(kind);
            project(&looped, n.app);
            let mut table = Vec::new();
            for (at, (name, blockers)) in steps.iter().enumerate() {
                let issue = format!("{}#{}", n.app, at + 2);
                looped.world.forge.add_issue(&issue, name, "A leaf.\n");
                let mut state = looped.world.forge.state();
                state.issues.get_mut(&issue).expect("child").parent = Some(n.epic.to_owned());
                drop(state);
                let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                step.blocked_by = larch_core::implement_epic::table::list(blockers);
                step.decided_alone = Some(0);
                table.push(step);
            }
            let run = Self::session(&looped, 1, limit);
            let table = StateTable {
                protocol: 3,
                ..StateTable::new(table)
            };
            run.save_table(&table).expect("table");
            Self::over(looped, run)
        }

        /// The plugin and the settings of a host's process.
        pub fn plugin(looped: &Loop) {
            set_test_var(TEST_NEWEST_PROTOCOL, "3");
            set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
            let plugin = looped.root().join(".claude-plugin");
            fs::create_dir_all(&plugin).expect("plugin");
            fs::write(
                plugin.join("plugin.json"),
                r#"{"name":"larch","version":"99.1.0"}"#,
            )
            .expect("plugin.json");
            let registry = looped.scratch().join("registry");
            set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
            set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
            // As Claude Code does for each command. No default branch has a run.
            set_test_var(ENV_CLAUDE_PID, &FAKE_DAEMON_PID.to_string());
            TEST_REPAIRS.set(Some(Arc::new(DefaultBranch::default())));
        }

        /// The thread's next calls are this host's, whose session runs in `pid`, where a
        /// test has several hosts.
        pub fn here(&self, pid: i32) {
            let world = &self.looped.world;
            set_test_forge(Some(world.forge.clone()));
            set_test_lift(Some((world.forge.clone(), "forge.test".to_owned())));
            set_test_locks(Some(world.scratch().join("locks")));
            set_test_env(Some(self.env.clone()));
            set_test_var(ENV_CLAUDE_PID, &pid.to_string());
        }

        /// The host of `run`, a session of `looped`.
        pub fn over(looped: Rc<Loop>, run: Run) -> Self {
            Self {
                looped,
                run,
                plays: None,
                jobs: Rc::default(),
                // Two looks a wait: each look reads every step's files.
                settings: Settings {
                    await_seconds: 10,
                    ..Settings::default()
                },
                root: root(),
                given: RefCell::default(),
                env: test_env().expect("the settings"),
                first: RefCell::default(),
                no_move: RefCell::default(),
                no_job: RefCell::default(),
                cancels: Cell::default(),
                no_checkpoints: RefCell::default(),
            }
        }

        pub fn session(looped: &Loop, n: u32, limit: Option<&str>) -> Run {
            Self::handed(looped, n, limit).0
        }

        /// [`Self::session`], and the handle that its start printed.
        pub fn handed(looped: &Loop, n: u32, limit: Option<&str>) -> (Run, String) {
            let printed = looped
                .start_limited(&looped.scratch(), None, &[], None, limit)
                .expect("loop-start");
            let protocol = value(&printed, "protocol").parse().expect("a protocol");
            let limit = limit.map(|_| value(&printed, "limit").to_owned());
            Self::loaded(looped, (n, value(&printed, "id")), protocol, limit)
        }

        /// What `start-run` loads for the session `n`, which the loop knows as `id`.
        pub fn loaded(
            looped: &Loop,
            (n, id): (u32, &str),
            protocol: u8,
            limit: Option<String>,
        ) -> (Run, String) {
            let lines = start_run(&StartRunArgs {
                scratch: looped.scratch(),
                epic: looped.epic.to_owned(),
                session: n,
                protocol,
                transcript: Some(looped.transcript.clone()),
                session_id: Some(id.to_owned()),
                loop_dir: Some(looped.dir()),
                limit,
            })
            .expect("start-run")
            .lines;
            agent(
                looped,
                &format!("s{n}"),
                &format!("session {n}"),
                None,
                Says::Working,
            );
            let run = Run {
                dir: PathBuf::from(lines[0].strip_prefix("run ").expect("run")),
            };
            // As `session --host wakes` keeps it: one_owner.rs tests the question.
            run.write("owner-mode", "wakes\t-\n").expect("mode");
            let handle = lines.iter().find_map(|it| it.strip_prefix("handle "));
            (run, handle.expect("handle").to_owned())
        }

        /// The run past its first checkpoint.
        pub fn begun(self) -> Self {
            assert_eq!(self.next(), "record checkpoint");
            verb(&["checkpoint", "--run", &self.dir()]).expect("checkpoint");
            self
        }

        pub fn dir(&self) -> String {
            self.run.dir.display().to_string()
        }

        pub fn step_dir(&self, step: &str) -> PathBuf {
            dir_of(&self.run, step)
        }

        pub fn call_at(&self, pace: &Pace, words: &[&str]) -> Verb {
            let run = self.dir();
            let words = [&["implement-epic", "session", "--run", &run], words].concat();
            let ImplementEpicCommand::Session(args) =
                Line::try_parse_from(words).expect("session").verb
            else {
                panic!("another verb");
            };
            let acted = |verb| match verb {
                ImplementEpicCommand::Next(_) => {
                    TEST_NOW.set(Some(pace.now()));
                    let mut done = acted(&self.root, verb)?;
                    done.lines.splice(0..0, self.first.borrow().clone());
                    Ok(done)
                }
                ImplementEpicCommand::Step(_) if self.no_move.borrow().is_some() => {
                    Err(self.no_move.take().unwrap_or_default().to_owned())
                }
                ImplementEpicCommand::Checkpoint(_) => {
                    let next = self.no_checkpoints.borrow_mut().pop().flatten();
                    next.map_or_else(|| acted(&self.root, verb), |why| Err(why.to_owned()))
                }
                ImplementEpicCommand::Step(_) if self.cancels.take() => {
                    let done = acted(&self.root, verb);
                    self.looped.end_as(true).expect("loop-end");
                    done
                }
                verb => acted(&self.root, verb),
            };
            let start = |dir: &Path, job: &str, words: &[String], _: u32| {
                if let Some(why) = self.no_job.take() {
                    return Err(why.to_owned());
                }
                let registry = bgjob_registry_root();
                let own = epic_driver::dirs(&self.run).into_iter();
                let own = own.filter(|(_, own)| own == dir).map(|(key, _)| key).next();
                let step = || dir.file_name().expect("step").display().to_string();
                let name = format!("{}:{job}", own.unwrap_or_else(step));
                let started = (name.clone(), words.to_vec());
                self.jobs.borrow_mut().started.push(started);
                let code = self.plays.as_ref().and_then(|plays| plays(words));
                if let Some(code) = code {
                    self.end_job(&name, code);
                } else {
                    let left = leave(dir, &registry, job);
                    self.jobs.borrow_mut().live.push((name, left));
                }
                Ok("BGJOB_STATUS=STARTED".to_owned())
            };
            let ports = Ports {
                verb: &acted,
                start: &start,
                root: &self.root,
            };
            let done = session_at(&self.run, &args, &ports, pace, &self.settings);
            if let Ok(Outcome { lines, .. }) = &done {
                let given = lines[0].strip_prefix("action ").expect("an action");
                self.given.borrow_mut().push(given.to_owned());
            }
            done
        }

        pub fn now() -> i64 {
            jiff::Timestamp::now().as_second()
        }

        pub fn call(&self, words: &[&str]) -> Vec<String> {
            let done = self.call_at(&Pace::fake(Self::now()), words);
            done.expect("session").lines
        }

        /// The next action, `<kind> <name>`.
        pub fn next(&self) -> String {
            self.after(&[])
        }

        /// The next action once the host has answered with `words`.
        pub fn after(&self, words: &[&str]) -> String {
            let lines = self.call(words);
            println!("{}", lines.join("\n"));
            lines[0]
                .strip_prefix("action ")
                .expect("an action")
                .to_owned()
        }

        pub fn refused(&self, words: &[&str]) -> String {
            let pace = Pace::fake(Self::now());
            self.call_at(&pace, words).expect_err("refused")
        }

        /// The owner of `step` ends with a PR whose CI runs: `advance` watches it.
        pub fn leaves_its_check(&self, kind: ForgeKind, step: &str) {
            let own = format!("{step} own");
            let n = names(kind);
            let pr = format!("{}{}7", n.app, n.change);
            let head = "a".repeat(40);
            self.looped.world.forge.add_change(&pr, "leaf", &head);
            let headings = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
            let run_name = self.run.dir.file_name().expect("run").to_string_lossy();
            let made = Transfer::new(
                (&run_name, step, &own),
                vec![(pr.clone(), head.clone(), "main".to_owned())],
                Vec::new(),
                "",
                &headings.concat(),
            )
            .expect("transfer");
            let text = serde_json::to_string(&made).expect("text");
            fs::write(self.step_dir(step).join(TRANSFER_FILE), text).expect("transfer");
            self.hand_back(step, "more", "first review", Some((&pr, &head)));
            self.agent(&format!("id-{step}"), &own, Says::Ended);
        }

        /// The agent `id`, described `description`, as the host's records say.
        pub fn agent(&self, id: &str, description: &str, says: Says) {
            let meta = self.looped.transcript.with_extension("");
            let meta = meta.join(format!("subagents/agent-{id}.meta.json"));
            // One that the host goes on with keeps the session that started it.
            let had = fs::read_to_string(&meta).ok();
            let had =
                had.map(|text| serde_json::from_str::<serde_json::Value>(&text).expect("meta"));
            let had = had.and_then(|had| Some(had["parentAgentId"].as_str()?.to_owned()));
            let session = had.unwrap_or_else(|| format!("s{}", self.run.session().0));
            agent(&self.looped, id, description, Some(&session), says);
            let step = description.split(' ').next().expect("a step");
            let step = key_in(description).unwrap_or_else(|| step.to_owned());
            if matches!(says, Says::Ended) {
                self.after_given(&step, &meta);
            }
        }

        /// Date `file` after the step's newest request, which this second may
        /// have been given for the next one.
        pub fn after_given(&self, step: &str, file: &Path) {
            let requests = requests_of(&self.step_dir(step)).expect("requests");
            let given = requests.last().and_then(|last| last.given).unwrap_or(0);
            let at = u64::try_from(Self::now().max(given + 1)).expect("time");
            let at = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
            let file = fs::File::options().write(true).open(file).expect("file");
            file.set_modified(at).expect("time");
            // The command records it at once, which is never before its date.
            if let Ok(left) = at.duration_since(SystemTime::now()) {
                std::thread::sleep(left);
            }
        }

        /// Send the owner the wake `name` and acknowledge it.
        pub fn woken(&self, name: &str, id: &str, description: &str) -> String {
            self.started(name, id, description)
        }

        /// Make the call of the start `name` and acknowledge it. No agent is asked for
        /// more without a word on what (#10632).
        pub fn started(&self, name: &str, id: &str, description: &str) -> String {
            if let Some((step, _)) = name.rsplit_once('.') {
                let requests = requests_of(&self.step_dir(step)).expect("requests");
                let due = requests.iter().flat_map(|request| &request.due);
                let mut more = due.filter(|due| due.cause == Cause::More);
                assert!(more.all(|due| !due.evidence.is_empty()), "{name}");
            }
            self.agent(id, description, Says::Working);
            self.after(&["--started", name, "--agent", id])
        }

        /// The answer of `step`'s agent, its account after it.
        pub fn hand_back(&self, step: &str, verdict: &str, next: &str, pr: Option<(&str, &str)>) {
            let requests = requests_of(&self.step_dir(step)).expect("requests");
            let last = requests.last().expect("a request");
            let mut text = format!(
                "handback: 3\nrequest: {}\nstep: {step}\nverdict: {verdict}\n",
                last.name()
            );
            if let Some((pr, head)) = pr {
                let _ = writeln!(text, "mr: {pr}\nhead: {head}");
            }
            if verdict == "already-done" {
                text += "done_by: x\n";
            }
            if next != "-" {
                let _ = writeln!(text, "next: {next}");
            }
            text += "end: handback\n";
            let account = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
            for (name, text) in [("handback.md", text), ("account.md", account.concat())] {
                let file = self.step_dir(step).join(name);
                fs::write(&file, text).expect("answer");
                self.after_given(step, &file);
            }
            let over = self.step_dir(step).join("turn-over");
            fs::write(over, last.number.to_string()).expect("over");
        }

        /// A hand-back of `step`, whose end the test wrote itself, as recorded.
        pub fn hand_back_read(&self, step: &str) {
            self.hand_back(step, "already-done", "-", None);
            let file = self.step_dir(step).join("handback.md");
            let line = RecordLine {
                digest: digest(&fs::read(&file).expect("handback")),
                path: file.display().to_string(),
                verdict: "already-done".to_owned(),
                when: jiff::Timestamp::try_from(
                    modified(&file).expect("file") + Duration::from_secs(1),
                )
                .expect("time"),
                written: None,
            };
            let dir = self.step_dir(step);
            fs::write(dir.join("recorded.tsv"), line.render()).expect("receipt");
            let text = fs::read_to_string(&file).expect("handback");
            answering::settle(&self.run, &dir, &text).expect("settled");
            let request = requests_of(&dir).expect("requests").pop().expect("one");
            outcomes::keep(&dir, &request.name(), &[]).expect("acted on");
            self.run.write("checkpointed", "").expect("saved");
        }

        pub fn record(&self, step: &str) {
            verb(&["record", "--run", &self.dir(), "--step", step]).expect("record");
            // Its answer may be dated later than this second.
            let receipts = self.step_dir(step).join("recorded.tsv");
            let text = fs::read_to_string(&receipts).expect("receipts");
            let mut last = last_record(&text).expect("a receipt");
            let answer = modified(&self.step_dir(step).join("handback.md")).expect("answer");
            let answer = answer + Duration::from_secs(1);
            last.when = last
                .when
                .max(jiff::Timestamp::try_from(answer).expect("time"));
            fs::write(&receipts, text + &last.render()).expect("receipts");
        }

        /// The step ends as the landing would leave it.
        pub fn finish(&self, step: &str) {
            let mut table = self.run.table().expect("table");
            table.get_mut(step).expect("step").state = StepState::Done;
            self.run.save_table(&table).expect("table");
            let mut lists = self.run.lists().expect("lists");
            lists.running.retain(|name| name != step);
            self.run.save_lists(&lists).expect("lists");
        }

        /// The live jobs, each with its words.
        pub fn live_jobs(&self) -> Vec<(String, Vec<String>)> {
            let jobs = self.jobs.borrow();
            let live = |name: &String| jobs.live.iter().any(|(job, _)| job == name);
            // Another session's jobs may have the same names.
            let of_this = |words: &Vec<String>| words.contains(&self.dir());
            let started = jobs.started.iter();
            let started = started.filter(|(name, words)| live(name) && of_this(words));
            started.cloned().collect()
        }

        /// The job ends with `done`, as its own command prints it.
        pub fn ended(&self, name: &str, done: &Outcome) {
            self.end_job(name, i32::from(done.code));
            let (step, job) = name.split_once(':').expect("a job");
            let output = self.step_dir(step).join(format!("bgjob/{job}.stdout.log"));
            fs::write(output, done.lines.join("\n") + "\n").expect("output");
        }

        /// The actions given so far.
        pub fn all_given(&self) -> Vec<String> {
            self.given.borrow().clone()
        }

        /// The job ends with `code`, its output written.
        pub fn end_job(&self, name: &str, code: i32) {
            self.lose_job(name);
            let (step, job) = name.split_once(':').expect("a job");
            let dir = self.step_dir(step).join("bgjob");
            fs::create_dir_all(&dir).expect("bgjob");
            fs::write(dir.join(format!("{job}.stdout.log")), "said\n").expect("output");
            let result = format!("BGJOB_RC={code}\n");
            fs::write(dir.join(format!("{job}.result.env")), result).expect("result");
        }

        /// The job is gone, and left nothing.
        pub fn lose_job(&self, name: &str) {
            self.jobs.borrow_mut().live.retain(|(job, _)| job != name);
        }

        pub fn jobs(&self) -> Vec<String> {
            let jobs = self.jobs.borrow();
            jobs.started.iter().map(|(name, _)| name.clone()).collect()
        }

        /// Change the row of `step`.
        pub fn row(&self, step: &str, change: impl FnOnce(&mut Step)) {
            let mut table = self.run.table().expect("table");
            change(table.get_mut(step).expect("step"));
            self.run.save_table(&table).expect("table");
        }

        /// The operator's question holds `step`.
        pub fn ask(&self, step: &str) {
            let row = WaitingRow {
                kind: WaitingKind::Question,
                reference: "q1".to_owned(),
                holds: vec![step.to_owned()],
                since: "2026-01-01T00:00:00Z".to_owned(),
                why: "Wall (order): May it go on?".to_owned(),
            };
            self.run.save_waiting(&[row]).expect("row");
        }

        /// Read what the session before left.
        pub fn read_on(&self) {
            let lines = self.call(&[]);
            assert_eq!(lines[0], "action judge continuation");
            let command = lines.iter().find_map(|line| line.strip_prefix("command "));
            let words: Vec<&str> = command.expect("a command").split(' ').collect();
            verb(&words).expect("read");
        }

        /// Break off after every agent of the session has ended.
        pub fn broken_off_quietly(&mut self, n: u32) {
            self.agent_of(n - 1, &format!("s{}", n - 1), Says::Ended);
            self.broken_off(n);
        }

        pub fn agent_of(&self, session: u32, id: &str, says: Says) {
            agent(&self.looped, id, &format!("session {session}"), None, says);
        }

        pub fn how(&self, step: &str) -> Vec<Option<How>> {
            requests_of(&self.step_dir(step))
                .expect("requests")
                .iter()
                .map(|request| request.ended.as_ref().map(|end| end.how))
                .collect()
        }

        /// Break this session off and start the next one, its steps as they are.
        pub fn broken_off(&mut self, n: u32) {
            let table = self.run.table().expect("table");
            self.followed(n, "\tbroken\t");
            self.run.save_table(&table).expect("table");
        }

        /// The loop ends this session with a line that has `how`, and session `n` has
        /// what the epic holds.
        pub fn followed(&mut self, n: u32, how: &str) {
            let ended = self.looped.end();
            assert!(ended[0].contains(how), "{ended:?}");
            self.run = Self::session(&self.looped, n, None);
        }
    }

    fn whole_session(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", ""), ("d", "a")]).begun();
        assert_eq!(host.next(), "start a.1");
        // Each acknowledgement brings the next start: none waits for an end.
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "start c.1");
        let lines = {
            host.agent("id-c", "c own", Says::Working);
            host.call(&["--started", "c.1", "--agent", "id-c"])
        };
        // One wait covers the three.
        assert_eq!(lines[0], "action wait -");
        for step in ["a", "b", "c"] {
            let line = format!("outstanding {step} {step}.1 running");
            assert!(lines.contains(&line), "{lines:?}");
        }

        // c's owner made a repair and waits in its turn for the check.
        let registry = host.looped.scratch().join("registry");
        let check = leave(&host.step_dir("c"), &registry, "ci-wait-1");

        // b's owner finishes before its CI: a job of the session goes on, and
        // no owner starts for it.
        host.leaves_its_check(kind, "b");
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs.borrow().started.len(), 1);
        assert_eq!(host.jobs.borrow().started[0].0, "b:advance-1");

        // a is done while the command waits: d starts, and b's check still runs.
        host.finish("a");
        host.hand_back_read("a");
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "start d.1");
        // c's check ends: that is its owner's to read, and starts nobody.
        drop(check);
        assert_eq!(host.started("d.1", "id-d", "d own"), "wait -");
        assert_eq!(host.how("c"), [None]);
        assert_eq!(host.how("a"), [Some(How::Result)]);
        assert_eq!(host.how("b"), [Some(How::Result)]);
        let requests = requests_of(&host.step_dir("d")).expect("requests");
        assert_eq!(owner_of(&requests).expect("owner").1, "id-d");

        // Acceptance 5: the count is that of the actions this test got.
        let given = host.given.borrow();
        let of = |kind: &str| {
            let start = format!("{kind} ");
            given.iter().filter(|one| one.starts_with(&start)).count()
        };
        assert_eq!((of("start"), of("wait"), of("record")), (4, 3, 1));
        assert_eq!(given.len(), 8);
        assert_eq!(
            reported(&host.run, "All done.\n".to_owned()).expect("counts"),
            "All done.\n\n\
             Actions given to the host: 7 (start 4, wait 3)\n\
             Requests of the owner: 4 (judgment 4)\n\
             Requests of the session: 8 (host 4, record 1, wait 3)"
        );
    }

    /// Acceptance 1 and 5.
    #[test]
    fn a_session_starts_what_is_ready_and_waits_once_for_all_of_it() {
        whole_session(ForgeKind::GitHub);
    }

    #[test]
    fn a_session_starts_what_is_ready_and_waits_once_for_all_of_it_on_gitlab() {
        whole_session(ForgeKind::GitLab);
    }

    /// Acceptance 1: a change that comes during the wait ends it at once.
    #[test]
    fn a_hand_back_during_the_wait_is_given_before_anything_else() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.settings = Settings::default();
        assert_eq!(host.next(), "start a.1");
        host.agent("id-a", "a own", Says::Working);
        let file = host.step_dir("a").join("handback.md");
        let start = Host::now();
        let pace = Pace::fake_then(start, move |now| {
            if now - start == 20 {
                fs::write(file.with_file_name("turn-over"), "1").expect("over");
                fs::write(&file, "step: a\nverdict: more\n").expect("handback");
            }
        });
        let words = ["--started", "a.1", "--agent", "id-a"];
        let lines = host.call_at(&pace, &words).expect("session").lines;
        assert_eq!(lines[0], "action judge a.1:refused", "{lines:?}");
        assert_eq!(pace.now(), start + 20);
    }

    fn launches(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        // Lost: nobody says whether the call was made, and no second one is.
        assert_eq!(host.next(), "confirm a.1");
        assert_eq!(host.next(), "start b.1");
        // The host's records prove b's call, whatever it answered.
        host.agent("id-b", "b own", Says::Working);
        let why = host.refused(&["--failed", "b.1", "--why", "no answer"]);
        assert!(why.contains("did start agent id-b"), "{why}");
        // a's made no agent: one new start, of the same description.
        assert_eq!(
            host.after(&["--failed", "a.1", "--why", "refused"]),
            "start a.2"
        );
        assert_eq!(host.how("a"), [Some(How::Failed), None]);
        assert!(
            host.step_dir("a")
                .join("unlaunched-1-brief-own.md")
                .exists()
        );
        // Its acknowledgement is lost too, but its agent is on record.
        host.agent("id-a", "a own", Says::Working);
        assert_eq!(host.next(), "wait -");
        let requests = requests_of(&host.step_dir("a")).expect("requests");
        assert_eq!(owner_of(&requests).expect("owner").1, "id-a");
        // An answer that contradicts the record changes nothing.
        let why = host.refused(&["--started", "a.2", "--agent", "id-x"]);
        assert!(why.contains("is agent id-a's"), "{why}");
        assert_eq!(
            host.given
                .borrow()
                .iter()
                .filter(|one| one.starts_with("start a"))
                .count(),
            2
        );
    }

    /// The plan's size reaches the owner of its step, and none of a step without one or
    /// of a part of a split.
    #[test]
    fn a_plans_size_reaches_the_owner_of_its_step() {
        let size = "size: 400 changed lines";
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", "")]);
            host.row("a", |row| row.note = format!("read #3 first ; {size}"));
            host.row("c", |row| {
                row.note = split_note(size, "a/app#4", &["c-p2".to_owned()]);
            });
            let host = host.begun();
            let mut next = host.next();
            for step in ["a", "b", "c"] {
                assert_eq!(next, format!("start {step}.1"));
                next = host.started(
                    &format!("{step}.1"),
                    &format!("id-{step}"),
                    &format!("{step} own"),
                );
                let brief = fs::read_to_string(host.step_dir(step).join("brief-own.md"));
                assert_eq!(brief.expect("a brief").contains(size), step == "a");
            }
        }
    }

    /// Point 8 of #10605: an owner that follows its brief gives a split that the command
    /// takes, and no part is told a size again.
    #[test]
    fn a_split_in_the_form_of_the_brief_is_taken() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]);
            host.row("a", |row| row.note = "size: 400 changed lines".to_owned());
            let host = host.begun();
            assert_eq!(host.next(), "start a.1");
            host.started("a.1", "id-a", "a own");
            let dir = host.step_dir("a");
            let brief = fs::read_to_string(dir.join("brief-own.md")).expect("a brief");
            let form = brief.split('`').find(|it| it.starts_with("Part <i> of #"));
            let form = form.expect("the form");
            let first = (form.replace("<i>", "2").replace("<issue number>", "2"))
                .replace("<estimate>", "900 lines")
                .replace("<size>", "400 changed lines");
            let split =
                "## 1. The parser\nneeds: -\n- it parses\n\n## 2. The verb\nneeds: 1\n- it files\n";
            fs::write(dir.join("split.md"), split).expect("split");
            let take = |first: &str| {
                let text = format!("{first}\n\nThe verb files.\n\n## Done when\n\n- it files\n");
                fs::write(dir.join("part-2.md"), text).expect("part");
                verb(&["split-start", "--run", &host.dir(), "--step", "a"]).expect("an answer")
            };
            for wrong in [
                "The verb".to_owned(),
                first.replace(" against 400 changed lines", ""),
            ] {
                let refused = take(&wrong);
                assert_eq!(refused.code, 1);
                assert!(
                    refused.lines[0].contains("first line is not"),
                    "{:?}",
                    refused.lines
                );
            }
            let taken = take(&first);
            assert_eq!(taken.code, 0, "{:?}", taken.lines);
            host.row("a", |row| row.state = StepState::Done);
            let table = host.run.table().expect("table");
            assert!(
                table.steps.iter().all(|it| !it.note.contains("size:")),
                "{table:?}"
            );
            assert_eq!(host.next(), "start a-p2.1");
            let brief = fs::read_to_string(host.step_dir("a-p2").join("brief-own.md"));
            let brief = brief.expect("the part's brief");
            assert!(!brief.contains("400 changed lines"), "{brief}");
        }
    }

    /// Acceptance 2: a failed launch and a lost acknowledgement.
    #[test]
    fn a_failed_and_an_unanswered_launch_are_told_apart() {
        launches(ForgeKind::GitHub);
    }

    #[test]
    fn a_failed_and_an_unanswered_launch_are_told_apart_on_gitlab() {
        launches(ForgeKind::GitLab);
    }

    /// #9558: a skill step's agent gets protocol 3's brief, and its short
    /// hand-back is recorded.
    #[test]
    fn a_skill_steps_agent_answers_in_the_short_form() {
        for kind in KINDS {
            let host = Host::new(kind, &[]);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.note = "/refresh".to_owned();
            let mut table = host.run.table().expect("table");
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            host.run.step_dir("k").expect("directory");
            let host = host.begun();
            assert_eq!(host.next(), "start k.1");
            let dir = host.step_dir("k");
            let text = fs::read_to_string(dir.join("brief-skill.md")).expect("brief");
            assert!(text.contains("handback: 3\n"), "{text}");
            assert_eq!(
                larch_core::implement_epic::brief::lint_filled(&text),
                [""; 0]
            );
            host.started("k.1", "id-k", "k skill");
            fs::write(dir.join("called"), "k skill\n").expect("called");
            // What its brief has it ask for its request.
            let asked = verb(&["owner-turn", "--run", &host.dir(), "--step", "k"]);
            let asked = asked.expect("owner-turn").lines;
            assert_eq!(asked[0], "request k.1");
            let file = dir.join("handback.md");
            assert!(
                asked.contains(&format!("expects {}", file.display())),
                "{asked:?}"
            );
            let text =
                "handback: 3\nrequest: k.1\nstep: k\nfinished: yes\nstopped: o/x\nend: handback\n";
            fs::write(&file, text).expect("hand-back");
            host.agent("id-k", "k skill", Says::Ended);
            host.next();
            assert_eq!(host.how("k"), [Some(How::Result)]);
        }
    }

    /// `record --reply` takes an owner's reply alone, so a skill step's agent that ends
    /// without its hand-back isn't asked for one (#10667).
    #[test]
    fn a_skill_steps_agent_without_a_hand_back_is_followed_at_once() {
        for kind in KINDS {
            let host = Host::new(kind, &[]);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.note = "/refresh".to_owned();
            let mut table = host.run.table().expect("table");
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            host.run.step_dir("k").expect("directory");
            let host = host.begun();
            assert_eq!(host.next(), "start k.1");
            host.started("k.1", "id-k", "k skill");
            host.agent("id-k", "k skill", Says::Ended);
            assert_eq!(host.next(), "start k.2");
            assert_eq!(host.how("k"), [Some(How::NoResult), None]);
        }
    }

    /// B313: one whose skill had begun is followed by a finish agent, and never closed over
    /// what is still under way, also in the next session.
    #[test]
    fn a_skill_that_had_begun_gets_a_finish_agent() {
        for (kind, is_over) in KINDS.into_iter().flat_map(|it| [(it, false), (it, true)]) {
            let host = Host::new(kind, &[]);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.note = "/refresh".to_owned();
            let mut table = host.run.table().expect("table");
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            host.run.step_dir("k").expect("directory");
            let mut host = host.begun();
            assert_eq!(host.next(), "start k.1");
            host.started("k.1", "id-k", "k skill");
            fs::write(host.step_dir("k").join("called"), "k skill\n").expect("called");
            if is_over {
                host.broken_off_quietly(2);
                host.read_on();
            }
            host.agent("id-k", "k skill", Says::Ended);
            assert_eq!(host.next(), "start k.2", "{is_over}");
            let table = host.run.table().expect("table");
            assert_eq!(table.get("k").expect("k").state, StepState::Doing);
        }
    }

    /// B313: where nobody can tell whether a skill had begun, its step alone is held, and the
    /// session isn't asked to close it.
    #[test]
    fn a_skill_whose_records_are_damaged_holds_its_own_step_alone() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let mut skill = Step::new("k", StepKind::Skill, None);
        skill.note = "/refresh".to_owned();
        let mut table = host.run.table().expect("table");
        table.steps.push(skill);
        host.run.save_table(&table).expect("table");
        let host = host.begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start k.1");
        host.started("k.1", "id-k", "k skill");
        fs::write(host.step_dir("k").join("called"), "k skill\n").expect("called");
        // No agent of it is at work any more.
        let list = host.run.dir.join("running");
        let running = fs::read_to_string(&list).expect("the list");
        let others: Vec<&str> = running.lines().filter(|it| *it != "k").collect();
        assert_ne!(others.len(), running.lines().count(), "{running}");
        fs::write(&list, others.join("\n") + "\n").expect("the list");
        host.agent("id-k", "k skill", Says::Ended);
        fs::write(host.step_dir("k").join("request-1.json"), "{").expect("damaged");
        host.hand_back("a", "more", "implement the rest", None);
        host.agent("id-a", "a own", Says::Ended);
        let next = verb(&["next", "--run", &host.dir()]).expect("next").lines;
        assert!(next.contains(&"close k".to_owned()), "{next:?}");
        let lines = host.call(&[]);
        println!("{}", lines.join("\n"));
        assert!(lines[0].ends_with(" a.2"), "{lines:?}");
        host.agent("id-a", "a own", Says::Working);
        let lines = host.call(&["--started", "a.2", "--agent", "id-a"]);
        assert_eq!(lines[0], "action judge k", "{lines:?}");
        assert!(lines[1].contains("request-1.json"), "{lines:?}");
    }

    /// The host that can start no agent ends the session, and nothing loops.
    #[test]
    fn a_step_whose_starts_fail_twice_gets_no_third() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(
            host.after(&["--failed", "a.1", "--why", "no slot"]),
            "start a.2"
        );
        assert_eq!(
            host.after(&["--failed", "a.2", "--why", "no slot"]),
            "end host"
        );
        assert_eq!(host.how("a"), [Some(How::Failed); 2]);
        // Neither brief stands for an agent.
        let names = [
            "brief-own.md",
            "unlaunched-1-brief-own.md",
            "unlaunched-2-brief-own.md",
        ];
        let there = names.map(|name| host.step_dir("a").join(name).exists());
        assert_eq!(there, [false, true, true]);
    }

    /// Acceptance 2: a late owner is asked once to stop, and later judged.
    #[test]
    fn a_late_owner_is_asked_to_stop_and_never_doubled() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
            let at = |minutes: i64| {
                let pace = Pace::fake(Host::now() + minutes * 60);
                host.call_at(&pace, &[]).expect("session").lines
            };
            let lines = at(31);
            assert_eq!(lines[0], "action stop a.1", "{lines:?}");
            assert!(lines.contains(&"agent id-a".to_owned()), "{lines:?}");
            assert_eq!(at(32)[0], "action wait -");
            let lines = at(60);
            assert_eq!(lines[0], "action judge a", "{lines:?}");
            assert!(lines[1].contains("no more time"), "{lines:?}");
            assert_eq!(at(61)[0], "action wait -");
        }
    }

    fn two_ends(kind: ForgeKind) {
        let mut host = Host::new(kind, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.agent("id-a", "a own", Says::Ended);
        host.agent("s1", "session 1", Says::Ended);
        host.broken_off(2);
        // What the session before left is read first.
        host.read_on();
        // Its owner is the same: the new session goes on with it.
        assert_eq!(host.next(), "wake a.2");
        assert_eq!(host.how("a"), [Some(How::NoResult), None]);
        assert_eq!(host.woken("a.2", "id-a", "a own"), "wait -");
        host.agent("id-a", "a own", Says::Ended);
        // Its reply may be a hand-back in form.
        assert_eq!(host.next(), "record a.2");
        let before = host.given.borrow().len();
        // Twice without a result, it is lost.
        assert_eq!(host.next(), "start a.3");
        assert_eq!(host.given.borrow().len(), before + 1, "no wait between");
        assert_eq!(
            host.how("a"),
            [Some(How::NoResult), Some(How::NoResult), None]
        );
        let request = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(2);
        assert_eq!(request.attempt, 2);
        assert_eq!(request.due[0].cause.as_str(), "stale");
    }

    /// Acceptance 2: an owner ends without a result in two sessions.
    #[test]
    fn two_owners_without_a_result_are_followed_without_another_wait() {
        two_ends(ForgeKind::GitHub);
    }

    #[test]
    fn two_owners_without_a_result_are_followed_without_another_wait_on_gitlab() {
        two_ends(ForgeKind::GitLab);
    }

    fn still_there(kind: ForgeKind, says: Says) {
        let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        host.agent("s1", "session 1", Says::Ended);
        host.agent("id-a", "a own", says);
        host.agent("id-b", "b own", Says::Ended);
        host.broken_off(2);
        host.read_on();
        // Acceptance 4: a restart keeps what runs, and starts only the other.
        assert_eq!(host.next(), "wake b.2");
        let lines = {
            host.agent("id-b", "b own", Says::Working);
            host.call(&["--started", "b.2", "--agent", "id-b"])
        };
        assert_eq!(lines[0], "action wait -");
        assert!(!host.step_dir("a").join("brief-own-2.md").exists());
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("recovering a session 1 ")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_live_owner_of_a_broken_session_stays_alone() {
        still_there(ForgeKind::GitHub, Says::Working);
    }

    #[test]
    fn a_live_owner_of_a_broken_session_stays_alone_on_gitlab() {
        still_there(ForgeKind::GitLab, Says::Working);
    }

    #[test]
    fn an_uncertain_owner_of_a_broken_session_stays_alone() {
        still_there(ForgeKind::GitHub, Says::Quiet);
    }

    #[test]
    fn an_uncertain_owner_of_a_broken_session_stays_alone_on_gitlab() {
        still_there(ForgeKind::GitLab, Says::Quiet);
    }

    fn approval(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let mut table = host.run.table().expect("table");
        let row = table.get_mut("a").expect("a");
        row.state = StepState::Agreed;
        let n = names(kind);
        row.mr = vec![format!("{}{}7", n.app, n.change)];
        row.head = vec!["a".repeat(40)];
        let forge = &host.looped.world.forge;
        forge.add_change(&row.mr[0], "a", &row.head[0]);
        host.run.save_table(&table).expect("table");
        // Its owner's result is recorded, and the session has settled its lines.
        let dir = host.step_dir("a");
        fs::create_dir_all(&dir).expect("step");
        let of = "handback: 3\nrequest: a.1\nstep: a\nverdict: agreed\nend: handback\n";
        answering::settle(&host.run, &dir, of).expect("settled");
        outcomes::keep(&dir, "a.1", &[]).expect("kept");
        // An earlier session's landing had the name of this one's, and was refused.
        outcomes::keep(&dir, "a:land-1:refused", &[]).expect("kept");
        host.ask("a");
        assert_eq!(host.next(), "start c.1");
        assert_eq!(
            host.started("c.1", "id-c", "c own"),
            "send notice:questions"
        );
        assert_eq!(host.after(&["--done", "notice:questions"]), "wait -");
        assert_eq!(host.jobs.borrow().started.len(), 0);
        host.run.save_waiting(&[]).expect("settled");
        // The landing is a job of the session's, once, and holds its step.
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.next(), "wait -");
        let words = {
            let jobs = host.jobs.borrow();
            assert_eq!(jobs.started.len(), 1);
            jobs.started[0].clone()
        };
        assert_eq!(words.0, "a:land-1");
        assert!(
            words
                .1
                .join(" ")
                .contains(&format!("--heads {}", "a".repeat(40)))
        );
        let why = host.refused(&["--done", "a:land-1"]);
        assert!(why.contains("still runs"), "{why}");
        host.end_job("a:land-1", 0);
        assert_eq!(host.next(), "judge a:land-1");
        // The owner's result before it isn't missing, also after a cut.
        let kept = || outcomes::read(&dir).expect("outcome").expect("kept");
        let lines = kept().lines;
        assert_ne!(lines, Vec::<String>::new());
        host.run.write("session-told", "").expect("cut");
        assert_eq!(host.next(), "judge a:land-1");
        assert_eq!(kept().lines, lines);
        // Not recorded yet: the step is not landed a second time.
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs.borrow().started.len(), 1);
        host.finish("a");
        assert_eq!(host.after(&["--done", "a:land-1"]), "start b.1");
        assert_eq!(operation_of(&host.step_dir("a")), Ok(None));
    }

    /// Acceptance 3, and an operation that ended and isn't recorded.
    #[test]
    fn a_question_holds_its_landing_and_dependents_alone() {
        approval(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_holds_its_landing_and_dependents_alone_on_gitlab() {
        approval(ForgeKind::GitLab);
    }

    /// Acceptance 4: nothing begins once the run may start no more, and what
    /// was prepared is given up.
    #[test]
    fn a_stop_begins_nothing_new() {
        for (file, text, end) in [
            ("tripped", "tripped a 200.00 100.00\n", "end tripwire"),
            ("draining", "\n", "end wind-down"),
        ] {
            let steps = [("a", ""), ("b", ""), ("c", "")];
            let host = Host::new(ForgeKind::GitHub, &steps).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
            // c is prepared, and the host never got it.
            assert_eq!(host.how("c"), [None]);
            host.run.write(file, text).expect("stop");
            // a's owner is still waited for.
            assert_eq!(host.next(), "confirm b.1");
            let words = ["--failed", "b.1", "--why", "none was made"];
            let lines = host.call(&words);
            assert!(!lines[0].contains("start"), "{lines:?}");
            host.finish("a");
            host.agent("id-a", "a own", Says::Ended);
            host.next();
            host.next();
            assert_eq!(host.next(), end);
            assert_eq!(host.how("b"), [Some(How::Failed)]);
            assert_eq!(host.how("c"), [Some(How::Withdrawn)]);
        }
    }

    /// Acceptance 4: a limited run counts before its agents start, and stops.
    #[test]
    fn a_limited_run_checkpoints_its_count_and_ends_at_its_limit() {
        let steps = ["a", "b", "c", "d", "e"].map(|name| (name, ""));
        let host = Host::limited(ForgeKind::GitHub, &steps, Some("2")).begun();
        // Each is counted, and no agent of it starts before a checkpoint has that.
        assert_eq!(host.next(), "record checkpoint");
        assert_eq!(host.how("a"), [None]);
        verb(&["checkpoint", "--run", &host.dir()]).expect("checkpoint");
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        assert!(!host.step_dir("c").exists());
        for step in ["a", "b"] {
            host.finish(step);
            host.agent(&format!("id-{step}"), &format!("{step} own"), Says::Ended);
            host.hand_back_read(step);
        }
        assert_eq!(host.next(), "end limit");
        // The epic isn't whole, so its final review doesn't begin.
        assert_eq!(host.jobs(), Vec::<String>::new());
    }

    /// The review of the epic begins by itself once the last child is done.
    #[test]
    fn the_last_child_brings_the_final_review() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.finish("a");
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), ["@cycle-1:epic-snapshot-1"]);
        let words = host.jobs.borrow().started[0].1.clone();
        assert_eq!(
            words[2..],
            ["epic-snapshot", "--run", &host.dir(), "--cycle", "1"]
        );
        let epic = host.looped.world.forge.state().issues[host.looped.epic].clone();
        assert!(epic.body.contains("Phase: grand-review cycle 1 round 1"));
    }

    /// Nothing of a phase begins before the epic says that it is there.
    #[test]
    fn a_move_that_the_epic_did_not_hear_of_is_told_again() {
        // The one before the move compares the children, and the other tells it.
        for (fails, phase) in [
            (vec![Some("the forge is down")], Phase::Children),
            (vec![Some("the forge is down"), None], Phase::GrandReview),
        ] {
            let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
            host.finish("a");
            let told = || {
                let epic = host.looped.world.forge.state().issues[host.looped.epic].clone();
                epic.body.contains("Phase: grand-review")
            };
            *host.no_checkpoints.borrow_mut() = fails;
            assert_eq!(host.next(), "record checkpoint");
            let now = progress::of_run(&host.run).expect("read").expect("one");
            assert_eq!(now.position.phase, phase);
            assert_eq!((host.jobs().len(), told()), (0, false));
            // The next pass goes on.
            assert_eq!(host.next(), "wait -");
            assert_eq!((host.jobs().len(), told()), (1, true));
        }
    }

    /// An open child that no step works holds the review until it has one.
    #[test]
    fn a_child_without_a_step_holds_the_review() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            host.finish("a");
            let issue = format!("{}#9", names(kind).app);
            host.looped.world.forge.add_issue(&issue, "b", "A leaf.\n");
            let mut state = host.looped.world.forge.state();
            state.issues.get_mut(&issue).expect("child").parent = Some(host.looped.epic.to_owned());
            drop(state);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge children");
            assert!(lines[1].contains(&format!("nostep {issue}")), "{lines:?}");
            assert_eq!(host.next(), "end operator");
            assert_eq!(host.jobs(), Vec::<String>::new());
            let next = crate::implement_epic_commands::steps::next(&host.run)
                .expect("next")
                .lines;
            let held = next.iter().find(|it| it.starts_with("phase "));
            assert!(
                held.is_some_and(|it| it.ends_with("its steps differ")),
                "{next:?}"
            );
        }
    }

    /// B325: a child whose status the forge refuses has its step, and gets no other one. The
    /// review goes on once the forge takes it.
    #[test]
    fn a_child_whose_status_is_refused_is_no_child_without_a_step() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            host.finish("a");
            let times = [("set_status".to_owned(), 1)];
            host.looped.world.forge.state().fail_times.extend(times);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge child-status", "{lines:?}");
            assert!(lines[1].starts_with("why differs a "), "{lines:?}");
            assert!(lines[1].contains(" not repaired: "), "{lines:?}");
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.jobs().len(), 1);
        }
    }

    /// An epic of protocol 2 keeps the session it has.
    /// #9792: the session checks the CI of a landed commit itself, and does
    /// not end the phase before it has a result.
    #[test]
    fn an_owed_check_of_a_landed_commit_runs_before_the_end() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-")]).begun();
            let (app, sha) = (names(kind).app, "a".repeat(40));
            host.row("a", |step| {
                step.state = StepState::Done;
                step.note = format!("post-merge owed {app} {sha}");
            });
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.next(), "wait -");
            let job = |number| format!("a:post-merge-{}-{number}", &sha[..12]);
            // The final review waits for its result.
            assert_eq!(host.jobs(), [job(1)]);
            let words = host.jobs.borrow().started[0].1.clone();
            assert_eq!(words[2], "post-merge");
            assert_eq!(words[5..], ["--project", app, "--commit", &sha]);
            // At its limit it is asked again; a failure is the session's.
            host.end_job(&job(1), 3);
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.jobs(), [job(1), job(2)]);
            host.end_job(&job(2), 1);
            assert_eq!(host.next(), "judge a");
            let forge = &host.looped.world.forge;
            let mut state = forge.state();
            state.requires_checks.insert(app.to_owned(), false);
            drop(state);
            let run = host.dir();
            let words = ["post-merge", "--run", &run, "--project", app];
            verb(&[&words[..], &["--commit", &sha]].concat()).expect("post-merge");
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.jobs()[2..], ["@cycle-1:epic-snapshot-1"]);
        }
    }

    #[test]
    fn protocol_two_has_no_session_command() {
        let (looped, run) = first(ForgeKind::GitHub);
        set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
        let run = run.dir.display().to_string();
        let why = verb(&["session", "--run", &run]).expect_err("refused");
        assert!(why.contains("protocol 2 has no `session` command"), "{why}");
    }

    fn one_slot(host: &Host) {
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        assert_eq!(host.next(), "start a.1");
    }

    /// An unstartable step leaves its slot to the others.
    #[test]
    fn a_step_that_cannot_start_takes_no_slot() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        one_slot(&host);
        let words = ["--failed", "a.1", "--why", "no slot"];
        assert_eq!(host.after(&words), "start a.2");
        let words = ["--failed", "a.2", "--why", "no slot"];
        assert_eq!(host.after(&words), "start b.1");
        assert_eq!(host.how("a"), [Some(How::Failed); 2]);
    }

    /// No table is no finished phase, before the first checkpoint and after it.
    #[test]
    fn a_run_without_a_table_starts_and_ends_nothing() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let table = host.run.dir.join("state.tsv");
        let text = fs::read_to_string(&table).expect("table");
        fs::remove_file(&table).expect("removed");
        assert_eq!([host.next(), host.next()], ["judge state"; 2]);
        fs::write(&table, text).expect("table");
        let host = host.begun();
        fs::remove_file(&table).expect("removed");
        assert_eq!([host.next(), host.next()], ["judge state"; 2]);
    }

    /// An approval rule that stayed lifted stops starts and landings, and is
    /// what the session ends with, also after the tripwire.
    #[test]
    fn an_approval_rule_left_lifted_ends_the_session_blocked() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", ""), ("c", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        host.row("c", |step| {
            step.state = StepState::Agreed;
            step.mr = vec![format!("{}!9", names(ForgeKind::GitHub).app)];
            step.head = vec!["a".repeat(40)];
        });
        let left = "approvals\tleft app!9 its rule\n";
        host.run.write("approvals-left", left).expect("left");
        host.run
            .write("tripped", "tripped a 200.00 100.00\n")
            .expect("trip");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        assert_eq!(host.how("b"), [Some(How::Withdrawn)]);
        host.finish("a");
        host.hand_back_read("a");
        host.agent("id-a", "a own", Says::Ended);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action end blocked");
        assert_eq!(lines[1], "why failed: approvals left app!9 its rule");
        assert_eq!(host.jobs(), [""; 0]);
    }

    /// What the filing of a step's older defects waits for is told once, with the
    /// command that takes the answer, and holds up nothing (#9738).
    #[test]
    fn a_waiting_filing_is_told_once() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        let older = host.step_dir("a").join("older.md");
        fs::write(
            &older,
            "look 1 B001: not filed yet\nmaybe 1 B001 a/app#4 It\ndiscussion /own/review-1\n",
        )
        .expect("older");
        host.agent("id-a", "a own", Says::Working);
        let told = host.call(&["--started", "a.1", "--agent", "id-a"]);
        assert_eq!(told[0], "action judge a:older", "{told:?}");
        assert!(
            told.contains(&"line a maybe 1 B001 a/app#4 It".to_owned()),
            "{told:?}"
        );
        let command = format!(
            "command file-older --run {} --step a [--looked <file>]",
            host.dir()
        );
        assert!(told.contains(&command), "{told:?}");
        let words = "line a discussion /own/review-1".to_owned();
        assert!(told.contains(&words), "{told:?}");
        assert_eq!(host.next(), "wait -");
        // While it can't be read, nothing of it is forgotten.
        let text = fs::read(&older).expect("older");
        fs::write(&older, [0xff]).expect("damaged");
        assert_eq!(host.next(), "judge a");
        fs::write(&older, text).expect("older");
        assert_eq!(host.next(), "wait -");
        fs::write(&older, "").expect("older");
        assert_eq!(host.next(), "wait -");
    }

    /// What can't be read of the run's questions keeps nothing of a step that is
    /// called `question` (#10688).
    #[test]
    fn a_step_called_question_is_no_question() {
        let host = Host::new(ForgeKind::GitHub, &[("question", "")]).begun();
        assert_eq!(host.next(), "start question.1");
        let older = host.step_dir("question").join("older.md");
        let waits = "look 1 B001: not filed yet\n";
        fs::write(&older, waits).expect("older");
        host.agent("id-a", "question own", Says::Working);
        let told = host.started("question.1", "id-a", "question own");
        assert_eq!(told, "judge question:older");
        fs::write(&older, "").expect("filed");
        let unsettled = host.run.dir.join("unsettled");
        fs::write(&unsettled, [0xff]).expect("damaged");
        assert_eq!(host.next(), "judge questions");
        fs::remove_file(&unsettled).expect("read again");
        assert_eq!(host.next(), "wait -");
        fs::write(&older, waits).expect("older");
        assert_eq!(host.next(), "judge question:older");
    }

    /// What the operator wrote comes before any start, and a ledger that can't
    /// be read is no empty one.
    #[test]
    fn the_inbox_is_settled_before_anything_starts() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", ""), ("c", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        let words = host.looped.dir().join("words.tsv");
        let head = "word\tkind\tdone\tinput\twords\n";
        fs::write(&words, format!("{head}w1\tword\t-\ti1\tHold b.\n")).expect("word");
        assert_eq!(host.started("a.1", "id-a", "a own"), "judge inbox");
        assert_eq!(host.next(), "wait -");
        // While it can't be read, nothing of it is forgotten.
        let text = fs::read(&words).expect("words");
        fs::write(&words, "damaged\n").expect("damaged");
        assert_eq!(host.next(), "judge inbox");
        fs::write(&words, text).expect("words");
        assert_eq!(host.next(), "wait -");
        // It holds b before it marks the word.
        host.ask("b");
        fs::write(&words, "damaged\n").expect("damaged");
        assert_eq!(host.next(), "judge inbox");
        assert_eq!(host.next(), "send notice:questions");
        assert_eq!(host.next(), "wait -");
        fs::remove_file(&words).expect("settled");
        assert_eq!(host.next(), "start c.1");
        assert_eq!(host.how("b"), [Some(How::Withdrawn)]);
        host.run.save_waiting(&[]).expect("settled");
        assert_eq!(host.started("c.1", "id-c", "c own"), "start b.2");
    }

    /// The operator cancels while a start is prepared: it is not given, and begins
    /// nothing.
    #[test]
    fn a_start_prepared_before_a_cancellation_is_not_given() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            host.cancels.set(true);
            let refused = host.call_at(&Pace::fake(Host::now()), &[]);
            let refused = refused
                .map(|it| (kind, it.lines))
                .expect_err("a start is given");
            assert_eq!(refused, "session 1 has ended: nothing was started");
            assert!(!host.cancels.get(), "no step was started");
            let made = requests_of(&host.step_dir("a")).expect("requests");
            assert!(made.len() == 1 && made[0].given.is_none(), "{made:?}");
            assert_eq!(host.jobs(), Vec::<String>::new());
        }
    }

    /// The host's records name the agent, though not whether it has ended.
    #[test]
    fn an_agent_whose_end_is_unread_is_no_failed_start() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        let before = Pace::fake(Host::now() - 2000);
        let lines = host.call_at(&before, &[]).expect("session").lines;
        assert_eq!(lines[0], "action start a.1");
        host.agent("id-a", "a own", Says::Quiet);
        let why = host.refused(&["--failed", "a.1", "--why", "no answer"]);
        assert!(why.contains("did start agent id-a"), "{why}");
        assert_eq!(host.how("a"), [None]);
        let requests = requests_of(&host.step_dir("a")).expect("requests");
        assert_eq!(owner_of(&requests).expect("owner").1, "id-a");
    }

    pub(in crate::implement_epic_commands) fn agreed(host: &Host, step: &str) {
        let n = names(ForgeKind::GitHub);
        host.row(step, |step| {
            step.state = StepState::Agreed;
            step.mr = vec![format!("{}{}7", n.app, n.change)];
            step.head = vec!["a".repeat(40)];
        });
    }

    /// A job without a result is told of and made again; so is one that a
    /// broken session left.
    #[test]
    fn a_job_without_a_result_is_made_again() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        agreed(&host, "a");
        *host.no_job.borrow_mut() = Some("no session owner");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a", "{lines:?}");
        assert!(lines[1].contains("no session owner"), "{lines:?}");
        assert_eq!(operation_of(&host.step_dir("a")), Ok(None));
        assert_eq!(host.next(), "wait -");
        host.lose_job("a:land-1");
        assert_eq!(host.next(), "judge a:land-1");
        assert_eq!(host.after(&["--done", "a:land-1"]), "wait -");
        assert_eq!(host.jobs(), ["a:land-1"; 2]);
        host.end_job("a:land-1", 0);
        host.broken_off_quietly(2);
        host.read_on();
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs().len(), 3);
        let operation = operation_of(&host.step_dir("a")).expect("read");
        assert_eq!(operation.expect("its own").key, host.run.session().1);
    }

    /// A session on a project whose default branch is red, `a` of it and `b` of
    /// another project.
    pub(in crate::implement_epic_commands) fn red() -> (Host, String) {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        let app = names(ForgeKind::GitHub).app;
        project(&host.looped, "a/other");
        let forge = &host.looped.world.forge;
        forge.add_issue("a/other#3", "b", "A leaf.\n");
        host.row("b", |step| step.issue = Some("a/other#3".to_owned()));
        *host.first.borrow_mut() = vec![format!("red-main {app} mine 90")];
        (host, format!("red-main {app}"))
    }

    /// The repair of a red default branch comes before its project's starts,
    /// once, and what follows waits for its end.
    #[test]
    fn a_red_default_branch_holds_its_projects_starts() {
        let (host, repair) = red();
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action start @red-main.1", "{lines:?}");
        assert!(
            lines.contains(&format!("description {repair}")),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|line| line.starts_with("model ")));
        assert_eq!(host.started("@red-main.1", "id-r", &repair), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        // Green again, and its agent still works.
        host.first.borrow_mut().clear();
        assert_eq!(host.next(), "wait -");
        host.agent("id-r", &repair, Says::Ended);
        assert_eq!(host.next(), "start a.1");
        *host.first.borrow_mut() = vec![format!("{repair} claimed -")];
        let app = names(ForgeKind::GitHub).app;
        // Another session repairs it, which asks nothing of this one.
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        for word in ["claimed", "retrying", "unknown"] {
            let row = format!("red-main {app} {word} -");
            *host.first.borrow_mut() = vec![row.clone()];
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action wait -");
            assert!(lines.contains(&row), "{lines:?}");
        }
        // The host's action, and the model that repairs.
        let counts = reported(&host.run, String::new()).expect("counts");
        assert!(counts.contains("host: 9 (start 3, wait 6)"), "{counts}");
        let of_it = "Requests of the red-main agent: 1 (repair 1)";
        assert!(counts.contains(of_it), "{counts}");
    }

    /// #10688: while the request of a repair can't be read, what was asked of it isn't
    /// forgotten.
    #[test]
    fn a_repair_that_cannot_be_read_is_confirmed_once() {
        let (host, _) = red();
        let before = Pace::fake(Host::now() - 2000);
        let lines = host.call_at(&before, &[]).expect("session").lines;
        assert_eq!(lines[0], "action start @red-main.1");
        assert_eq!(host.next(), "confirm @red-main.1");
        assert_eq!(host.next(), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        let file = host.run.dir.join("red-main").join(Request::file(1));
        let text = fs::read(&file).expect("its text");
        fs::write(&file, "damaged").expect("damaged");
        assert_eq!(host.next(), "judge red-main");
        fs::write(&file, text).expect("its text");
        assert_eq!(host.next(), "wait -");
    }

    /// A repair whose call nothing shows is asked about, and never made twice.
    #[test]
    fn a_repair_that_nothing_shows_is_confirmed() {
        let (host, repair) = red();
        host.finish("b");
        let before = Pace::fake(Host::now() - 2000);
        let lines = host.call_at(&before, &[]).expect("session").lines;
        assert_eq!(lines[0], "action start @red-main.1");
        assert_eq!([host.next(), host.next()], ["confirm @red-main.1"; 2]);
        host.agent("id-r", &repair, Says::Quiet);
        assert_eq!(host.next(), "wait -");
        host.agent("id-r", &repair, Says::Ended);
        // Red still: one more, and then no other.
        assert_eq!(host.next(), "start @red-main.2");
        let again = format!("{repair} 2");
        assert_eq!(host.started("@red-main.2", "id-r2", &again), "wait -");
        host.agent("id-r2", &again, Says::Ended);
        // And again all the same, after a pause, in which its project's steps go on.
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        let lines = host.call(&[]);
        assert!(
            lines.iter().any(|it| it.contains("red after 2 repairs")),
            "{lines:?}"
        );
        let later = Pace::fake(Host::now() + 700);
        let lines = host.call_at(&later, &[]).expect("session").lines;
        assert_eq!(lines[0], "action start @red-main.3", "{lines:?}");
    }

    /// The tries of the loop's earlier sessions count, and one that was never given
    /// doesn't (#10634).
    #[test]
    fn the_tries_of_earlier_sessions_count() {
        let (host, repair) = red();
        host.finish("b");
        let app = names(ForgeKind::GitHub).app;
        let tries = host.looped.dir().join("red-main-tries");
        let before = format!("{app} 80 old/1 over\n{app} 90 old/2 failed\n");
        fs::write(&tries, &before).expect("tries");
        assert_eq!(host.next(), "start @red-main.1");
        let dir = host.run.dir.join("red-main");
        let mut kept = requests_of(&dir).expect("requests").remove(0);
        kept.given = None;
        save(&dir, &kept).expect("not given");
        host.first.borrow_mut().clear();
        host.next();
        // The failed one has its end now, from which the next pause counts.
        let kept = fs::read_to_string(&tries).expect("tries");
        assert!(kept.starts_with(before.trim_end()), "{kept}");
        assert_eq!(kept.lines().count(), 2, "{kept}");
        host.agent("id-a", "a own", Says::Working);
        host.started("a.1", "id-a", "a own");
        *host.first.borrow_mut() = vec![format!("red-main {app} mine 90")];
        assert_eq!(host.next(), "start @red-main.2");
        let again = format!("{repair} 2");
        host.started("@red-main.2", "id-r", &again);
        host.agent("id-r", &again, Says::Ended);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(
            lines.iter().any(|it| it.contains("red after 2 repairs")),
            "{lines:?}"
        );
    }

    /// Without the session's process nobody could claim a repair: the session is told,
    /// with the call that names it, and nothing else waits for that.
    #[test]
    fn a_session_whose_process_is_unknown_is_told_so() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        // No process has it.
        set_test_var(ENV_CLAUDE_PID, "0");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge red-main", "{lines:?}");
        assert!(lines[1].contains("CLAUDE_PID names the session's process"));
        let (names_it, call) = lines[2]
            .split_once(' ')
            .and_then(|(_, it)| it.split_once(' '))
            .expect("a call");
        assert_eq!(call, format!("session --run {}", host.dir()));
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        let lines = host.call(&[]);
        assert!(
            lines
                .iter()
                .any(|it| it.starts_with("open judge red-main unasked"))
        );
        // The call as it is given.
        assert_eq!(names_it, "LARCH_CLAUDE_PID=\"$PPID\"");
        set_test_var(ENV_LARCH_CLAUDE_PID, &FAKE_DAEMON_PID.to_string());
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -");
        assert!(!lines.iter().any(|it| it.contains("red-main")), "{lines:?}");
    }

    /// A check of a landed commit that can't start or fails: the session is told of it,
    /// it is made again, and a second failure stays.
    #[test]
    fn a_check_that_fails_is_told_of_and_made_once_more() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "-")]).begun();
        let (app, sha) = (names(ForgeKind::GitHub).app, "a".repeat(40));
        host.row("a", |step| {
            step.state = StepState::Done;
            step.note = format!("post-merge owed {app} {sha}");
        });
        let job = |number| format!("a:post-merge-{}-{number}", &sha[..12]);
        *host.no_job.borrow_mut() = Some("no session owner");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a");
        assert!(lines[1].ends_with("could not be started: no session owner"));
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), [job(1)]);
        host.end_job(&job(1), 1);
        *host.no_job.borrow_mut() = Some("no session owner");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a");
        assert!(
            lines[1].ends_with(&format!(": see {}", &job(1)[2..])),
            "{lines:?}"
        );
        // It can't be made again: that is told once too, and tried at each look.
        let lines = host.call(&[]);
        assert!(lines[1].ends_with("could not be started: no session owner"));
        *host.no_job.borrow_mut() = Some("no session owner");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let open = lines.iter().filter(|it| it.starts_with("open judge a "));
        assert_eq!(open.count(), 2);
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), [job(1), job(2)]);
        host.end_job(&job(2), 1);
        assert_eq!(host.next(), "judge a");
        assert_eq!(host.next(), "end operator");
        assert_eq!(host.jobs().len(), 2);
    }

    /// The red check of an earlier session (#10465): this one has no job of it, so the
    /// kept result is what the session reads, without a job that an ending session would stop.
    #[test]
    fn a_red_check_of_an_earlier_session_is_judged_by_its_kept_result() {
        for (kind, is_ending) in [
            (ForgeKind::GitHub, false),
            (ForgeKind::GitLab, false),
            (ForgeKind::GitHub, true),
            (ForgeKind::GitLab, true),
        ] {
            let host = Host::new(kind, &[("a", "-")]).begun();
            let (app, sha) = (names(kind).app, "a".repeat(40));
            host.row("a", |step| step.state = StepState::Done);
            if is_ending {
                let left = "approvals\tleft app!9 its rule\n";
                host.run.write("approvals-left", left).expect("left");
            }
            let kept = [
                "pipeline red failed u/p",
                "failed 7 test script_failure u/7",
            ];
            keep_red(&host.run, (app, &sha), &kept);
            *host.first.borrow_mut() = vec![format!("post-merge a {app} {sha} red")];
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge a", "{lines:?}");
            let (_, file) = lines[1].split_once(" red: see ").expect("a file");
            let text = fs::read_to_string(file).expect("the result");
            assert_eq!(text.lines().collect::<Vec<_>>(), kept);
            assert_eq!(host.jobs(), Vec::<String>::new());
        }
    }

    /// A red landed commit whose branch somebody repairs has its report: the
    /// emergency issue, and no other is filed.
    #[test]
    fn a_red_commit_under_repair_is_told_with_the_emergency_issues() {
        let both = Some(["90", "91"]);
        for (answer, issues) in [
            ("claimed 90,91", both),
            ("waiting 90,91", both),
            ("claimed -", None),
        ] {
            let host = Host::new(ForgeKind::GitHub, &[("a", "-")]).begun();
            let (app, sha) = (names(ForgeKind::GitHub).app, "a".repeat(40));
            host.row("a", |step| step.state = StepState::Done);
            *host.first.borrow_mut() = vec![
                format!("red-main {app} {answer}"),
                format!("post-merge a {app} {sha} red"),
            ];
            keep_red(&host.run, (app, &sha), &["pipeline red failed u/p"]);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge a");
            // Which of them is of this commit's failure, the session reads.
            let own = lines
                .iter()
                .find_map(|line| line.strip_prefix("emergency "));
            let named = issues.map(|all| all.map(|issue| format!("{app}#{issue}")).join(","));
            assert_eq!(own.map(str::to_owned), named, "{lines:?}");
            assert!(
                !lines.iter().any(|line| line.contains("--reported")),
                "{lines:?}"
            );
        }
    }

    /// A later session of the loop finds the branch red: that holds nothing. One that a
    /// person started or resumed the loop with does.
    #[test]
    fn only_the_first_session_of_a_loop_repairs_before_its_steps() {
        for (is_first, then) in [(true, "start b.1"), (false, "start a.1")] {
            let (host, repair) = red();
            let id = if is_first {
                host.run.session().1
            } else {
                "an-earlier-one".to_owned()
            };
            fs::write(host.looped.dir().join("by-person"), id).expect("the mark");
            assert_eq!(host.next(), "start @red-main.1");
            assert_eq!(host.started("@red-main.1", "id-r", &repair), then);
        }
        // Which of the two can't be told.
        let (host, _) = red();
        let mark = host.looped.dir().join("by-person");
        fs::remove_file(&mark).expect("the mark");
        fs::create_dir(&mark).expect("no file");
        let told = host.call_at(&Pace::fake(Host::now()), &[]);
        assert!(told.err().is_some_and(|why| why.contains("by-person")));
    }

    /// Another run of the same session finds the repair that is at work.
    #[test]
    fn a_repair_of_another_run_of_the_session_is_the_only_one() {
        let (host, repair) = red();
        host.finish("b");
        host.agent("id-r", &repair, Says::Working);
        assert_eq!(host.next(), "wait -");
        host.agent("id-r", &repair, Says::Ended);
        assert_eq!(host.next(), "start @red-main.1");
    }

    /// A repair that can't be read may be at work: nothing starts beside it.
    #[test]
    fn a_repair_that_cannot_be_read_holds_every_start() {
        let (host, repair) = red();
        assert_eq!(host.next(), "start @red-main.1");
        host.agent("id-r", &repair, Says::Working);
        let file = host.run.dir.join("red-main/request-1.json");
        fs::write(&file, "damaged\n").expect("damaged");
        host.first.borrow_mut().clear();
        assert_eq!([host.next(), host.next()], ["judge red-main"; 2]);
    }

    /// A repair that is no longer due gives way to its project's starts.
    #[test]
    fn a_repair_never_given_is_dropped_once_green() {
        let (host, _) = red();
        host.finish("b");
        assert_eq!(host.next(), "start @red-main.1");
        let dir = host.run.dir.join("red-main");
        let mut cut = requests_of(&dir).expect("requests").remove(0);
        cut.given = None;
        save(&dir, &cut).expect("cut");
        host.first.borrow_mut().clear();
        assert_eq!(host.next(), "start a.1");
        let ended = requests_of(&dir).expect("requests").remove(0).ended;
        assert_eq!(ended.expect("ended").how, How::Withdrawn);
    }

    /// Nor does a project that turns red later give one up: its repair needs none.
    #[test]
    fn a_start_prepared_before_a_later_red_keeps_its_slot() {
        let (host, repair) = red();
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        let red = host.first.take();
        assert_eq!(host.next(), "start a.1");
        let dir = host.step_dir("a");
        let mut cut = requests_of(&dir).expect("requests").remove(0);
        cut.given = None;
        save(&dir, &cut).expect("cut");
        *host.first.borrow_mut() = red;
        assert_eq!(host.next(), "start @red-main.1");
        assert_eq!(host.started("@red-main.1", "id-r", &repair), "start a.1");
        assert_eq!(host.how("a"), [None]);
    }

    /// The project under repair leaves the only slot to the others.
    #[test]
    fn a_red_project_takes_no_slot() {
        let (host, repair) = red();
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        assert_eq!(host.next(), "start @red-main.1");
        assert_eq!(host.started("@red-main.1", "id-r", &repair), "start b.1");
    }

    /// No repair begins once nothing new may, for it lands too.
    #[test]
    fn a_stopped_session_repairs_no_default_branch() {
        for (file, end) in [
            ("tripped", "end tripwire"),
            ("approvals-left", "end blocked"),
        ] {
            let (host, _) = red();
            host.run.write(file, "left it so\n").expect("stop");
            assert!(repairs_nothing(&host.run).expect("protocol"));
            assert_eq!(host.next(), end);
            assert!(!host.run.dir.join("red-main").exists());
        }
    }

    /// An answer that only words tie to a question leaves that question open,
    /// and holds nothing else.
    #[test]
    fn an_unmatched_answer_stops_nobody_else() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        host.ask("b");
        let row = "/an/earlier/run\tq1\t-\t-\t-\t-\tYes.\tWall (order): May it go on?";
        let answers = host.looped.dir().join("answered.tsv");
        fs::write(&answers, format!("{ANSWERED_HEADER_60}\n{row}\n")).expect("answered");
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "judge unmatched");
        assert_eq!(host.next(), "send notice:questions");
        assert_eq!(host.next(), "wait -");
        host.finish("a");
        host.hand_back_read("a");
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "end operator");
    }

    /// A preparation cut off after the brief, before and after the step moved,
    /// is made whole.
    #[test]
    fn a_preparation_cut_off_is_made_again() {
        for state in [StepState::Todo, StepState::Doing] {
            let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            let dir = host.step_dir("b");
            let mut cut = requests_of(&dir).expect("requests").remove(0);
            cut.launch = None;
            save(&dir, &cut).expect("cut");
            host.row("b", |step| step.state = state);
            assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
            assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
            let table = host.run.table().expect("table");
            assert_eq!(table.get("b").expect("b").state, StepState::Doing);
        }
    }

    /// A reformat that can't start is told of, and the others go on.
    #[test]
    fn a_reformat_that_cannot_start_stops_nobody_else() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]);
        host.row("a", |step| step.kind = StepKind::Reformat);
        let host = host.begun();
        *host.no_move.borrow_mut() = Some("no branch");
        assert_eq!(host.next(), "start b.1");
        *host.no_move.borrow_mut() = Some("no branch");
        assert_eq!(host.started("b.1", "id-b", "b own"), "judge a");
        assert_eq!(host.jobs(), [""; 0]);
    }

    /// A step that can't be moved leaves nothing behind.
    #[test]
    fn a_step_that_cannot_move_gets_its_start_later() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        *host.no_move.borrow_mut() = Some("disk full");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a", "{lines:?}");
        assert!(lines[1].contains("disk full"), "{lines:?}");
        assert_eq!(host.how("a"), [Some(How::Failed)]);
        assert_eq!(host.run.lists().expect("lists").running, [""; 0]);
        assert_eq!(host.next(), "start a.2");
    }

    /// A start the host never got proves no agent, also to the next session.
    #[test]
    fn a_start_never_given_holds_nothing_after_a_break() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.how("b"), [None]);
        host.agent("id-a", "a own", Says::Quiet);
        host.broken_off_quietly(2);
        host.read_on();
        assert_eq!(host.next(), "start b.2");
        assert_eq!(host.how("b"), [Some(How::Withdrawn), None]);
        assert!(!host.step_dir("a").join("brief-own-2.md").exists());
    }

    /// `reformat-do`, then `reformat-check`, each recorded.
    #[test]
    fn a_reformat_is_checked_once_its_change_is_there() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        host.row("a", |step| step.kind = StepKind::Reformat);
        let host = host.begun();
        assert_eq!(host.next(), "wait -");
        host.end_job("a:reformat-do-1", 0);
        assert_eq!(host.next(), "judge a:reformat-do-1:refused");
        host.row("a", |step| step.mr = vec!["a/app#7".to_owned()]);
        assert_eq!(host.after(&["--done", "a:reformat-do-1:refused"]), "wait -");
        assert_eq!(host.jobs(), ["a:reformat-do-1", "a:reformat-check-1"]);
    }

    /// A chore that did its actions asks for its Done-when, and one that
    /// stopped waits for its question. Neither runs again by itself.
    #[test]
    fn a_chore_ends_with_its_done_when() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "a")]);
        host.row("a", |step| step.kind = StepKind::Chore);
        let host = host.begun();
        assert_eq!(host.next(), "wait -");
        host.end_job("a:chore-1", 1);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a:chore-1");
        assert!(lines[1].contains("aren't all done"), "{lines:?}");
        host.ask("a");
        assert_eq!(host.after(&["--done", "a:chore-1"]), "end operator");
        host.run.save_waiting(&[]).expect("settled");
        assert_eq!(host.next(), "wait -");
        host.end_job("a:chore-2", 0);
        let lines = host.call(&[]);
        assert!(
            lines[1].contains("does its issue's Done-when hold?"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line.starts_with("yes step --run ")));
        let why = host.refused(&["--done", "a:chore-2"]);
        assert!(why.contains("neither closed nor held"), "{why}");
        host.finish("a");
        assert_eq!(host.after(&["--done", "a:chore-2"]), "start b.1");
    }

    /// A step may be called as the action begins that hands over a bug of larch (#10663).
    #[test]
    fn a_step_called_notice_has_its_answers() {
        let host = Host::new(ForgeKind::GitHub, &[("notice", ""), ("b", "notice")]);
        host.row("notice", |step| step.kind = StepKind::Chore);
        let host = host.begun();
        assert_eq!(host.next(), "wait -");
        host.end_job("notice:chore-1", 0);
        assert_eq!(host.next(), "judge notice:chore-1");
        host.finish("notice");
        assert_eq!(host.after(&["--done", "notice:chore-1"]), "start b.1");
    }

    /// Nothing starts before the continuation was read, not only asked for.
    #[test]
    fn a_continuation_that_was_not_read_is_asked_for_again() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.broken_off_quietly(2);
        assert_eq!([host.next(), host.next()], ["judge continuation"; 2]);
        let verb = |file: &str| verb(&["continuation-read", "--run", &host.dir(), "--file", file]);
        verb("/no/such/file").expect_err("unread");
        assert_eq!(host.next(), "judge continuation");
        // The loop's ledger names the file this session was given.
        let ledger = host.looped.dir().join("sessions.tsv");
        let text = fs::read_to_string(&ledger).expect("ledger");
        let key = host.run.session().1;
        let rows = text.lines().map(|line| {
            let mut cells: Vec<&str> = line.split('\t').collect();
            if cells[1] == key {
                cells[4] = "/given/it's $5/continue.md";
            }
            cells.join("\t") + "\n"
        });
        fs::write(&ledger, rows.collect::<String>()).expect("ledger");
        let lines = host.call(&[]);
        let call = lines[2].strip_prefix("command ").expect("a command");
        let call = super::super::words(call).expect("its words");
        assert_eq!(call[3..], ["--file", "/given/it's $5/continue.md"]);
    }

    /// A refused hand-back is no result: its step gets a successor.
    #[test]
    fn a_refused_hand_back_is_asked_for_again() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
            fs::write(host.step_dir("a").join("handback.md"), "no form\n").expect("handback");
            fs::write(host.step_dir("a").join("turn-over"), "1").expect("over");
            assert_eq!(host.next(), "judge a.1:refused");
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.after(&["--done", "a.1:refused"]), "wait -");
            // Its agent may still act.
            assert_eq!(host.next(), "wait -");
            host.agent("id-a", "a own", Says::Ended);
            assert_eq!(host.next(), "wake a.2");
            assert_eq!(host.how("a"), [Some(How::NoResult), None]);
        }
    }

    /// The reply is asked for once, however long something of it may still act.
    #[test]
    fn a_reply_is_asked_for_once() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        // A subagent of its own still works.
        agent(&host.looped, "id-f", "a fix 1", Some("id-a"), Says::Working);
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "record a.1");
        assert_eq!([host.next(), host.next()], ["wait -"; 2]);
        agent(&host.looped, "id-f", "a fix 1", Some("id-a"), Says::Ended);
        assert_eq!(host.next(), "wake a.2");
    }
}
