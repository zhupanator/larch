//! Whole epics of protocol 3 (#9576), on both fake forges: the packaged plugin
//! without `/implement` drives them from the first child to the closing. The host
//! here does only what an action's lines say. What owners, the driver and the
//! reviewers judge is played, and every job runs as its own words say.
mod accounts;
mod debugged;
mod decided;
mod held;
mod shown;
#[cfg(test)]
pub mod whole_epic_tests {
    use super::super::{
        ODD_FOLDER, check,
        loop_ledger::loop_ledger_tests::Loop,
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, parsed, verb},
        whole_run::{
            harness::plugin_root,
            panel::{Call, FakePanel},
            scenario_k::install,
        },
        words as of_shell,
    };
    use super::shown::shown_tests::{
        account, account_turn, failed, hand_back, launch, next, one, then, turn, typed_out,
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, Run,
        advancing::{Ports, advance_at},
        binding::Pace,
        bindings::{bgjob_registry_root, set_test_processes, set_test_var, test_processes},
        epic_driver::turn_at,
        epic_snapshot::{folder, of_cycle},
        evidence_gate::TEST_DEMANDS,
        handles::expand,
        looping::record_answer_from,
        one_owner::owner_turn_at,
        programs::set_test_programs,
        progress,
        review_first::{
            dispatch::{Effects, NO_JOB},
            review_first_at,
        },
        session_requests::{requests_of, save},
    };
    use crate::review_engine_commands::confirming;
    use larch_core::{
        ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessFuture, ProcessRequest,
        implement_epic::{
            ci::Conclusion,
            epic_snapshot::{
                Change as Landing, Snapshot,
                map::{Judged, inventory},
            },
            forge::{Branch, DefaultCi, ForgeKind, RunForge as _},
            grand_driver::{cycle_of, description},
            grand_review::Reference,
            origins::Input,
            repair_children::repaired_by,
            requests::Request,
            table::{StateTable, Step, StepKind},
        },
        review_engine::{
            ledger::{Answer, At, Covered, Excluded, Kind as Why, Status},
            subject::Digest,
        },
        shell_quote,
    };
    use larch_test_support::{CallHook, FakePipeline, RecordedGit, git};
    use regex::Regex;
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, BTreeSet},
        ffi::OsString,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        rc::Rc,
        sync::{Arc, Mutex},
    };

    /// Git in this process, and the scripted Codex and Claude.
    pub(in super::super) struct Machine {
        pub panel: FakePanel,
        /// Whose recorded answers git gives here.
        answers: &'static str,
    }

    impl ExternalProcessRunner for Machine {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            stop: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            if matches!(request.program(), ExternalProgram::Git(_)) {
                return Box::pin(
                    async move { RecordedGit::new(self.answers).run(request, stop).await },
                );
            }
            Box::pin(async move { self.panel.programs().run(request, stop).await })
        }
    }

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        fs::write(path, text).expect("file");
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    /// A step's change in the clone of its owner.
    pub(in super::super) struct Change {
        pub project: String,
        pub own: PathBuf,
        pub pr: Cell<Option<u32>>,
        /// The owner's agent and what it is described as.
        pub owner: RefCell<(String, String)>,
    }

    /// Whether a run stops before what is named.
    pub(in super::super) type Halts = Box<dyn FnMut(&str) -> bool>;

    /// An agent that waits in its turn for what is due next.
    struct Waiter {
        step: String,
        id: String,
        described: String,
        /// What it was told at its start.
        told: String,
        /// An owner's turn. A driver's is in `told`.
        call: Vec<String>,
    }

    pub(in super::super) struct Whole {
        pub host: Host,
        /// The handle that the session's start printed.
        pub handle: String,
        pub kind: ForgeKind,
        pub plot: Arc<Mutex<Plot>>,
        pub changes: RefCell<BTreeMap<String, Rc<Change>>>,
        /// The brief that each owner's start named.
        pub briefs: RefCell<BTreeMap<String, String>>,
        /// The agents that wait in their turns, where the host can't wake them.
        waiting: RefCell<Vec<Waiter>>,
        /// The number of the PR that is opened next.
        next: Cell<u32>,
        pub machine: Arc<Machine>,
        /// The actions given, but for waits.
        pub acts: RefCell<Vec<String>>,
        /// Each job that ran, with its session.
        pub jobs: RefCell<Vec<(u32, String)>>,
        /// How often the session was told to wait.
        pub waits: Cell<usize>,
        /// Asked with `action <kind> <name>` before each action, with a job's name before
        /// it runs, and with `after <job>` once it ran and nobody has heard of it: `true`
        /// ends [`Self::goes`] there.
        pub halts: RefCell<Halts>,
        /// Whether the agent whose start brought the action has yet to end a wait.
        working: Cell<bool>,
        /// The next merge has the operator cancel while the forge makes it.
        pub cancels: Cell<bool>,
    }

    /// The words after the launcher of the installation, which a job's command begins with.
    fn called<'a>(root: &str, words: &'a [String]) -> Vec<&'a str> {
        assert_eq!(words[0], format!("{root}/scripts/larch.sh"));
        assert!(Path::new(&words[0]).is_file());
        assert_eq!(words[1], "implement-epic");
        words[2..].iter().map(String::as_str).collect()
    }

    /// The command line `call` of larch, with its handle put as a real call's is.
    fn by_handle(call: &str) -> Result<Outcome, String> {
        let words = of_shell(call).expect("a command");
        let words = words.into_iter().map(OsString::from).collect();
        let words = expand(words).unwrap_or_else(|why| panic!("{call}: {why}"));
        let words = words.iter().map(|it| it.to_str().expect("text"));
        own_turn(&words.collect::<Vec<_>>())
    }

    /// The command line `call` of larch, as a shell hands it over.
    fn run(call: &str) -> Result<Outcome, String> {
        let words = of_shell(call)?;
        verb(&words.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// The verb of an agent's own turn, which may wait: a clock of its own goes on
    /// meanwhile. Any other verb is run as it is.
    fn own_turn(words: &[&str]) -> Result<Outcome, String> {
        let pace = Pace::fake(Host::now());
        match parsed(words) {
            ImplementEpicCommand::OwnerTurn(args) => owner_turn_at(&args, &pace, &Run::settings()?),
            ImplementEpicCommand::GrandTurn(args) => turn_at(&args, &pace, &Run::settings()?),
            _ => verb(words),
        }
    }

    /// The start of a reviewers' job, which runs by its own words at once.
    fn reviewers(root: &str, job: &str, words: &[String]) -> String {
        let hosts = test_processes();
        set_test_processes(None);
        let ImplementEpicCommand::ReviewFirst(args) = parsed(&called(root, words)) else {
            panic!("{words:?}");
        };
        let done = review_first_at(&args, Some(root), &NO_JOB).expect("the reviewers' job");
        set_test_processes(hosts);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        format!("STARTED {job}")
    }

    /// The value of `label` among an action's lines.
    fn said<'a>(lines: &'a [String], label: &str) -> &'a str {
        let line = lines.iter().find_map(|line| line.strip_prefix(label));
        line.unwrap_or_else(|| panic!("no `{label}` in {lines:?}"))
    }

    impl Whole {
        /// An epic of `steps`, each with its project and its blockers.
        pub fn new(kind: ForgeKind, steps: &[(&str, &str, &str)], plot: Plot) -> Self {
            Self::answered("whole_epic", kind, steps, plot)
        }

        /// [`Self::new`], where git gives the recorded `answers`.
        pub fn answered(
            answers: &'static str,
            kind: ForgeKind,
            steps: &[(&str, &str, &str)],
            plot: Plot,
        ) -> Self {
            Self::over(Loop::new(kind), answers, steps, plot)
        }

        /// [`Self::answered`], over the loop `looped`.
        fn over(
            looped: Loop,
            answers: &'static str,
            steps: &[(&str, &str, &str)],
            plot: Plot,
        ) -> Self {
            let looped = Rc::new(looped);
            let kind = looped.world.forge.kind();
            install(looped.root(), "99.1.0");
            Host::plugin(&looped);
            let n = names(kind);
            let at = looped.world.scratch().join("git");
            for project in [n.app, n.lib] {
                let source = at.join(project).join("source");
                fs::create_dir_all(&source).expect("folder");
                git(&source, &["init", "-q", "-b", "main"]);
                write(&source, "CONTRIBUTING.md", "Lose nothing.\n");
                write(&source, "lib/shop.ex", "defmodule Shop do\nend\n");
                commit(&source, "The start");
                let served = at.join(project).join("served.git");
                let words = ["clone", "-q", "--bare"];
                let paths = [source.display().to_string(), served.display().to_string()];
                git(&at, &[&words[..], &[&paths[0], &paths[1]]].concat());
                looped.world.forge.add_project(project);
                let head = git(&source, &["rev-parse", "HEAD"]);
                let mut state = looped.world.forge.state();
                let settings = state.settings.get_mut(project).expect("project");
                settings.clone_url.clone_from(&paths[1]);
                "main".clone_into(&mut settings.default_branch);
                let branch = Branch {
                    head,
                    protected: false,
                    default: true,
                };
                state.branches.insert(format!("{project}:main"), branch);
                drop(state);
            }
            let mut table = Vec::new();
            for (at, (name, project, blockers)) in steps.iter().enumerate() {
                let issue = format!("{project}#{}", at + 2);
                let body = format!("What {name} is.\n\n## Acceptance\n\n1. {name} works.\n");
                looped.world.forge.add_issue(&issue, name, &body);
                let mut state = looped.world.forge.state();
                state.issues.get_mut(&issue).expect("child").parent = Some(n.epic.to_owned());
                drop(state);
                let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                step.blocked_by = larch_core::implement_epic::table::list(blockers);
                step.decided_alone = Some(0);
                table.push(step);
            }
            let mut state = looped.world.forge.state();
            let epic = state.issues.get_mut(n.epic).expect("the epic");
            "The shop.\n\n## Exit\n\n1. All of it works.\n".clone_into(&mut epic.body);
            drop(state);
            let machine = Arc::new(Machine {
                answers,
                panel: FakePanel::new(&looped.world.scratch().join("panel")),
            });
            for program in &plot.away {
                machine.panel.script(program, &[Call::Fail; 40]);
            }
            let waits = plot.waits;
            let plot = Arc::new(Mutex::new(plot));
            let own = plot.clone();
            let says = move |program: &str, stage: &Path| {
                let is_away = own.lock().expect("the plot").away.contains(&program);
                (!is_away).then(|| reviewer(&own, program, stage))
            };
            machine.panel.answer_by(says);
            set_test_programs(machine.clone());
            set_test_var("PATH", &machine.panel.path());
            TEST_DEMANDS.set(Some(Arc::new(confirming::demands)));
            let (run, handle) = Host::handed(&looped, 1, None);
            if waits {
                // The run asks.
                fs::remove_file(run.dir.join("owner-mode")).expect("the mode");
            }
            let table = StateTable {
                protocol: 3,
                ..StateTable::new(table)
            };
            run.save_table(&table).expect("table");
            let root = looped.root().display().to_string();
            let mut host = Host::over(looped, run);
            host.root = root;
            Self {
                host,
                handle,
                kind,
                plot,
                changes: RefCell::default(),
                briefs: RefCell::default(),
                waiting: RefCell::default(),
                next: Cell::new(50),
                machine,
                acts: RefCell::default(),
                jobs: RefCell::default(),
                waits: Cell::default(),
                halts: RefCell::new(Box::new(|_| false)),
                working: Cell::new(false),
                cancels: Cell::new(false),
            }
        }

        pub fn at(&self) -> PathBuf {
            self.host.looped.world.scratch().join("git")
        }

        pub fn pr(&self, change: &Change) -> String {
            let number = change.pr.get().expect("a PR");
            format!("{}{}{number}", change.project, names(self.kind).change)
        }

        /// Do what the command asks for until the session ends: the lines of its end.
        pub fn goes(&self) -> Vec<String> {
            self.goes_on(self.host.call(&[]))
        }

        /// The same from the action of `lines` on.
        pub fn goes_on(&self, mut lines: Vec<String>) -> Vec<String> {
            for _ in 0..200 {
                println!("{}", lines.join("\n"));
                let act = lines[0].strip_prefix("action ").expect("an action");
                let (kind, name) = act.split_once(' ').expect("a name");
                if (self.halts.borrow_mut())(&lines[0]) {
                    return lines;
                }
                if kind != "wait" {
                    self.acts.borrow_mut().push(act.to_owned());
                }
                match kind {
                    "end" => return lines,
                    "wait" => {
                        self.waits.set(self.waits.get() + 1);
                        let served = self.serves();
                        let others = lines[1].starts_with("why the machine has no free place");
                        let ends = self.working.get() || served || others;
                        let ends = ends || !self.host.live_jobs().is_empty();
                        assert!(ends, "a wait for nothing: {lines:?}");
                        if !self.runs_jobs() {
                            return lines;
                        }
                    }
                    // The answer brings the next action.
                    "start" | "wake" => {
                        lines = self.agent(name, &lines);
                        self.working.set(true);
                        continue;
                    }
                    "record" => {
                        let call = said(&lines, "command ");
                        run(call).expect("recorded");
                    }
                    "judge" => self.judges(name, &lines),
                    // Asked at first, and again once a wake failed.
                    "confirm" => {
                        assert_eq!(name, "host");
                        let waits = self.plot.lock().expect("the plot").waits;
                        let said = if waits { "no" } else { "yes" };
                        let line = lines.iter().find_map(|it| it.strip_prefix(said));
                        let line = format!("then {}", line.expect("an answer").trim_start());
                        let words = then(&self.host.dir(), &[line], &[]).expect("an answer");
                        lines =
                            (self.host).call(&words.iter().map(String::as_str).collect::<Vec<_>>());
                        continue;
                    }
                    _ => panic!("{lines:?}"),
                }
                // An action without this line has the plain command run again.
                let has_then = lines.iter().any(|it| it.starts_with("then "));
                let words = if has_then {
                    then(&self.host.dir(), &lines, &[]).expect("what comes then")
                } else {
                    Vec::new()
                };
                lines = self
                    .host
                    .call(&words.iter().map(String::as_str).collect::<Vec<_>>());
                self.working.set(false);
            }
            panic!("it never ends: {:?}", self.acts.borrow());
        }

        /// The session's text, as it is installed.
        pub fn text(&self) -> String {
            let text = "skills/implement-epic/references/v3/session.md";
            fs::read_to_string(Path::new(&self.host.root).join(text)).expect("the text")
        }

        /// Run the command that the session's text gives as `form`, with `given` in the
        /// places it leaves open.
        pub fn by_the_text(&self, form: &str, given: &[(&str, &str)]) -> Vec<String> {
            let text = self.text();
            assert!(text.contains(&format!("`{form}`")), "no `{form}`");
            let dir = shell_quote(&self.host.dir());
            let mut call = form
                .replace("<handle>", &self.handle)
                .replace("<run>", &dir);
            for (open, word) in given {
                call = call.replace(open, word);
            }
            assert!(!call.contains('<'), "{call}");
            let done = by_handle(&call).unwrap_or_else(|why| panic!("{call}: {why}"));
            println!("{call}\n{}", done.lines.join("\n"));
            done.lines
        }

        /// What only the session can decide.
        pub fn judges(&self, name: &str, lines: &[String]) {
            // What the review says happened: the text tells what each word means.
            if name.starts_with('@') && !name.contains(':') {
                let text = self.text();
                for why in lines[1..].iter().filter_map(|it| it.strip_prefix("why ")) {
                    let word = why.split_whitespace().next().expect("a word");
                    assert!(text.contains(&format!("`{word}`")), "{why}");
                }
                return;
            }
            if name == "continuation" {
                let call = said(lines, "command ");
                let done = run(call).expect("read");
                println!("{}", done.lines.join("\n"));
                return;
            }
            if name.starts_with("question:") {
                let call = said(lines, "decide ").replace("<what>", "'The first.'");
                run(&call.replace("<why>", "'The plan says so.'")).expect("decided");
                return;
            }
            match said(lines, "why ") {
                // Its `then` line has it made again.
                why if why.starts_with("its job left no output: ") => {}
                // Its issue's new status alone, where no PR of its own closed it.
                "its result is recorded, and asks for a judgment" => {
                    let mut told = lines.iter().filter(|it| it.starts_with("line "));
                    assert!(told.all(|it| it.starts_with("line status ")), "{lines:?}");
                }
                why if why == format!("close {name}") => {
                    self.by_the_text("step --handle <handle> close <step>", &[("<step>", name)]);
                }
                _ => panic!("{lines:?}"),
            }
        }

        /// What the job `name` does by its `words`.
        pub fn does(&self, name: &str, words: &[&str]) -> Outcome {
            let session = self.host.run.session().0;
            self.jobs.borrow_mut().push((session, name.to_owned()));
            let done = match words[0] {
                "advance" => self.advance(words),
                "land" => self.land(name, words),
                _ => {
                    let hosts = test_processes();
                    set_test_processes(None);
                    let done = verb(words);
                    set_test_processes(hosts);
                    done
                }
            };
            done.unwrap_or_else(|why| panic!("{name}: {why}"))
        }

        /// Do what each live job does, and end it. `false` when it was stopped there.
        pub fn runs_jobs(&self) -> bool {
            let mut jobs = self.host.live_jobs();
            let is_steps = |it: &(String, Vec<String>)| !it.0.starts_with('@');
            if self.plot.lock().expect("the plot").steps_first && jobs.iter().any(is_steps) {
                jobs.retain(is_steps);
            }
            for (name, words) in jobs {
                if (self.halts.borrow_mut())(&name) {
                    return false;
                }
                let words = called(&self.host.root, &words);
                let done = self.does(&name, &words);
                println!("{name}: {}\n{}", done.code, done.lines.join("\n"));
                if (self.halts.borrow_mut())(&format!("after {name}")) {
                    return false;
                }
                // Nobody edits an issue here, so no snapshot may say so. Only an owner
                // can have replaced what a PR says.
                let calls = self.plot.lock().expect("the plot").calls.clone();
                let is_rewritten = calls.iter().any(|it| it.starts_with("rewrite "));
                let mut changed = done.lines.iter().filter(|it| it.starts_with("changed "));
                // What the landings brought before a review was lost went with its records.
                let is_anew = progress::review(&self.host.run).expect("the review") > 1;
                let other = changed.find(|it| {
                    !(is_rewritten && it.ends_with("50: its text")
                        || is_anew && it.ends_with(": it was left out"))
                });
                assert_eq!(other, None);
                self.host.ended(&name, &done);
                self.unregistered(&name);
            }
            true
        }

        /// The registry forgets the ended job `name`, as its daemon has it do.
        fn unregistered(&self, name: &str) {
            let (step, job) = name.split_once(':').expect("a job");
            let dir = self.host.step_dir(step).display().to_string();
            let registry = bgjob_registry_root();
            for row in fs::read_dir(registry).expect("the registry") {
                let row = row.expect("a row").path();
                let text = fs::read_to_string(&row).unwrap_or_default();
                if text.contains(&dir) && text.contains(job) {
                    fs::remove_file(row).expect("removed");
                }
            }
        }

        fn advance(&self, words: &[&str]) -> Result<Outcome, String> {
            let root = self.host.root.clone();
            let effects = Effects {
                start: &|_, job, words, _| Ok(reviewers(&root, job, words)),
                ..NO_JOB
            };
            let ImplementEpicCommand::Advance(args) = parsed(words) else {
                panic!("{words:?}");
            };
            let ports = Ports {
                root: Some(&root),
                effects: &effects,
                acting: &|_, _| Ok(Vec::new()),
            };
            advance_at(&args, &ports)
        }

        /// The landing of a step's PR, which the forge merges into what `main` is then.
        fn land(&self, name: &str, words: &[&str]) -> Result<Outcome, String> {
            let step = name.split(':').next().expect("a step");
            let change = self.changes.borrow()[step].clone();
            let own = &change.own;
            git(own, &["fetch", "-q", "origin"]);
            git(own, &["checkout", "-q", "-B", "merged", "origin/main"]);
            git(own, &["merge", "-q", "--no-ff", "-m", "Merge it", step]);
            let merged = git(own, &["rev-parse", "HEAD"]);
            git(own, &["checkout", "-q", step]);
            let forge = &self.host.looped.world.forge;
            let green = vec![vec![check("mix", Conclusion::Success)]];
            forge.script_checks(&change.project, &merged, green);
            let mut state = forge.state();
            let after = DefaultCi {
                pipeline: "900".to_owned(),
                status: "success".to_owned(),
                ended: Some(0),
                checks: vec![check("mix", Conclusion::Success)],
                ..DefaultCi::default()
            };
            let of_main = format!("{}@{merged}", change.project);
            state.default_ci.insert(of_main, [Some(after)].into());
            state.merge_commits.insert(self.pr(&change), merged.clone());
            let pushed = own.clone();
            let cancelled = self.cancels.take().then(|| self.host.run.path("cancelled"));
            let hook = move || {
                git(&pushed, &["push", "-q", "origin", "merged:main"]);
                // The operator's cancellation comes while the forge merges.
                if let Some(file) = cancelled {
                    fs::write(file, "").expect("the mark");
                }
            };
            state
                .before
                .insert("merge".to_owned(), CallHook(Box::new(hook)));
            drop(state);
            let done = verb(words);
            let mut state = forge.state();
            // Once: another landing has a hook of its own.
            if state.before.remove("merge").is_none() {
                let main = format!("{}:main", change.project);
                state.branches.get_mut(&main).expect("main").head = merged;
            }
            drop(state);
            // One that finds it merged already did nothing.
            let merged = format!("merged {step}");
            if matches!(&done, Ok(done) if done.lines.contains(&merged)) {
                let did = format!("land {step}");
                self.plot.lock().expect("the plot").calls.push(did);
            }
            done
        }

        /// The agent of the request `name` does its work. What the session is told
        /// meanwhile, once it has started that agent.
        pub fn agent(&self, name: &str, lines: &[String]) -> Vec<String> {
            let (key, _) = Request::named(name).expect("a request");
            let is_new = lines[0].starts_with("action start ");
            let root = &self.host.root;
            let (id, described, told) = if is_new {
                let (described, brief) = launch(root, key, lines).expect("a launch");
                let number = self.acts.borrow().len();
                let told = typed_out(&fs::read_to_string(brief).expect("the brief"));
                (format!("id-{number}"), described.to_owned(), told)
            } else {
                let id = one(lines, "agent ").expect("whom").to_owned();
                let known = self
                    .changes
                    .borrow()
                    .get(key)
                    .map(|it| it.owner.borrow().1.clone());
                let told = one(lines, "say ").expect("what").to_owned();
                let driver = || description(cycle_of(key).expect("a cycle"), 1);
                (id, known.unwrap_or_else(driver), told)
            };
            if !is_new && self.is_lost(key) {
                let given = [("<what the host answered>", "no such agent")];
                let words = failed(&self.host.dir(), lines, &given).expect("the answer");
                return (self.host).call(&words.iter().map(String::as_str).collect::<Vec<_>>());
            }
            let answer = then(&self.host.dir(), lines, &[("<its id>", &id)]).expect("the answer");
            assert_eq!(answer, ["--started", name, "--agent", &id]);
            self.host.agent(&id, &described, Says::Working);
            let after = self
                .host
                .call(&answer.iter().map(String::as_str).collect::<Vec<_>>());
            // Its work takes it a while, for which nobody waits here.
            let dir = self.host.step_dir(key);
            let mut request = requests_of(&dir).expect("requests").pop().expect("one");
            request.given = request.given.map(|given| given - 5);
            save(&dir, &request).expect("request");
            let mut call = Vec::new();
            if key.starts_with('@') {
                // Its command is in its brief at first, and then in each wake.
                self.driver(key, &told);
            } else {
                // So is the owner's. Its brief is the one that its start named.
                if is_new {
                    self.briefs
                        .borrow_mut()
                        .insert(key.to_owned(), told.clone());
                }
                call = turn(root, &told).expect("its command");
                let words: Vec<&str> = call.iter().map(String::as_str).collect();
                let asked = own_turn(&words).expect("owner-turn").lines;
                assert_eq!(one(&asked, "expects "), one(lines, "expects "));
                self.owner(key, (&id, &described), (&words, &asked));
            }
            if self.plot.lock().expect("the plot").waits {
                self.waiting.borrow_mut().push(Waiter {
                    step: key.to_owned(),
                    id,
                    described,
                    told,
                    call,
                });
            } else {
                self.host.agent(&id, &described, Says::Ended);
            }
            after
        }

        /// Each agent that waits in its turn looks once what is due, does it, and ends
        /// when it is told to. Whether one did anything.
        fn serves(&self) -> bool {
            let mut any = false;
            for one in self.waiting.take() {
                let words: Vec<&str> = one.call.iter().map(String::as_str).collect();
                let lines = if words.is_empty() {
                    self.driver(&one.step, &one.told)
                } else {
                    own_turn(&words).expect("owner-turn").lines
                };
                if lines[0].starts_with("end: ") {
                    self.host.agent(&one.id, &one.described, Says::Ended);
                    any = true;
                    continue;
                }
                if lines[0].starts_with("request ") {
                    any = true;
                    if !words.is_empty() {
                        self.owner(&one.step, (&one.id, &one.described), (&words, &lines));
                    }
                }
                self.waiting.borrow_mut().push(one);
            }
            any
        }

        /// Whether the host has lost the owner of `step` now. It has once.
        fn is_lost(&self, step: &str) -> bool {
            let lost = &mut self.plot.lock().expect("the plot").lost;
            let at = lost.iter().position(|it| *it == step);
            at.map(|at| lost.remove(at)).is_some()
        }

        /// The driver answers all that its turn shows: the lines of its first look.
        pub fn driver(&self, key: &str, told: &str) -> Vec<String> {
            let cycle = key.strip_prefix("@cycle-").expect("a cycle");
            let call = Regex::new(r"grand-turn --handle [^\s`]+").expect("a pattern");
            let call = call.find(told).expect("its command").as_str();
            let mut first = Vec::new();
            for _ in 0..9 {
                let turn = by_handle(call).expect("grand-turn").lines;
                println!("{}", turn.join("\n"));
                if first.is_empty() {
                    first.clone_from(&turn);
                }
                let Some(ask) = turn.iter().find_map(|it| it.strip_prefix("ask ")) else {
                    return first;
                };
                let (question, file) = ask.split_once(' ').expect("a file");
                let request = fs::read_to_string(file).expect("the question");
                println!("{request}");
                // The code of a check is not that of the cycle, and is there.
                let code = format!("code {question} ");
                let code = turn.iter().find_map(|it| it.strip_prefix(&code));
                let is_checks = ["@repairs-", "@closing."];
                let is_checks = is_checks.iter().any(|it| question.starts_with(it));
                assert_eq!(code.is_some(), is_checks, "{question}: {turn:?}");
                if let Some(code) = code {
                    let trees = fs::read_dir(code).expect("the code");
                    assert_ne!(trees.count(), 0, "{code}");
                }
                let answer = self.judged(cycle, question, &request);
                let file = self.at().join("driver-answer");
                fs::write(&file, &answer).expect("answer");
                let words = format!("{call} --answer {question} --file {}", file.display());
                let mut taken = by_handle(&words);
                // Only the refusal tells which carried items need an answer.
                if let Err(why) = &taken
                    && let Some((_, open)) = why.split_once(" carried item(s): ")
                {
                    let (open, _) = open.split_once(": name one").expect("what to do");
                    let answer = about(&answer, open.split(", "));
                    fs::write(&file, answer).expect("answer");
                    taken = by_handle(&words);
                }
                let taken = taken.unwrap_or_else(|why| panic!("{question}: {why}"));
                println!("{}", taken.lines.join("\n"));
            }
            panic!("the driver's turn never ends");
        }

        /// What the driver says to `question`.
        fn judged(&self, cycle: &str, question: &str, request: &str) -> String {
            match question.rsplit('/').next().expect("a name") {
                "map" => {
                    let of = cycle.parse().expect("a number");
                    let snapshot = of_cycle(&self.host.run, of).expect("read");
                    let (snapshot, id) = snapshot.expect("a snapshot");
                    map(&snapshot, &id)
                }
                "choice" => {
                    let binding = request.lines().next().expect("binding");
                    let all = items(request).into_iter();
                    let all: Vec<String> = all.map(|it| format!("## {it}. as 2")).collect();
                    marked(&format!("{binding}\n{}", all.join("\n")))
                }
                name if name.starts_with("repairs") => {
                    let mut text = request.lines().next().expect("binding").to_owned() + "\n";
                    let (_, found) = request.split_once("\n# The findings\n").expect("some");
                    let (found, _) = found.split_once("\n# Earlier repairs").expect("an end");
                    // Each is a child's, with its step's own file.
                    let found = found.lines().filter_map(|it| it.strip_prefix("## "));
                    for (number, one) in (1..).zip(found) {
                        let (name, title) = one.split_once(". ").expect("a title");
                        let (project, name) = name.rsplit_once(' ').expect("a project");
                        let _ = write!(
                            text,
                            "## {number} in {project}\ntitle: Repair: {title}\nfinds: {name}\nwhy: one cause\nlines: 20\nchanges: lib/shop.ex\n"
                        );
                    }
                    marked(&text)
                }
                "words" => words(request),
                "panel-specialists" => {
                    let items = request.lines().filter_map(|it| it.strip_prefix("## "));
                    let lines: Vec<String> = items.map(|it| format!("{it}: state")).collect();
                    lines.join("\n") + "\n"
                }
                name if name.starts_with("positions") => wants(request, "driver"),
                _ if request.contains("\n# The harm `") => {
                    weighs(request, &self.plot.lock().expect("the plot").remedies)
                }
                name if name.starts_with("harms-") => {
                    let mut text = request.lines().next().expect("binding").to_owned() + "\n";
                    let names = request.lines().filter_map(|it| it.strip_prefix("## "));
                    let names = names.filter_map(|it| Some(it.split_once(" in ")?.0));
                    let names: BTreeSet<&str> = names.collect();
                    for (number, name) in (1..).zip(names) {
                        let _ = write!(text, "## {number}\nharm: {name}\npath: unknown\n");
                    }
                    marked(&text)
                }
                _ => panic!("{question}: {request}"),
            }
        }

        pub fn owner(
            &self,
            step: &str,
            (id, described): (&str, &str),
            (turn, asked): (&[&str], &[String]),
        ) {
            println!("{}", asked.join("\n"));
            let known = self.changes.borrow().get(step).cloned();
            let Some(change) = known else {
                let table = self.host.run.table().expect("table");
                let issue = table.get(step).and_then(|it| it.issue.clone());
                let state = self.host.looped.world.forge.state();
                let title = state.issues[&issue.expect("an issue")].title.clone();
                drop(state);
                if title.contains(OF_WORDS) {
                    let plot = self.plot.lock().expect("the plot");
                    let asks = plot.asks.filter(|_| did(&plot.calls, "rewrite ") > 0);
                    drop(plot);
                    if let Some(question) = asks {
                        return self.asks(step, (turn, asked), question);
                    }
                    return self.rewrites(step, (turn, asked));
                }
                return self.opens(step, (id, described), (turn, asked));
            };
            change.owner.replace((id.to_owned(), described.to_owned()));
            self.answers(step, &change, (turn, asked));
        }

        /// The owner asks `question`, and hands back without a PR.
        fn asks(&self, step: &str, (turn, asked): (&[&str], &[String]), question: &str) {
            let request = one(asked, "request ").expect("its request");
            let text = format!(
                "handback: 3\nrequest: {request}\nstep: {step}\nverdict: escalate\nmr: -\nhead: -\ndone_by: -\nescalate: question {question}\nend: handback\n"
            );
            self.ends_turn(step, (turn, asked), &text);
        }

        /// The owner replaces what a landed PR says of itself, by the command that its
        /// brief shows, and hands back without a PR of its own.
        fn rewrites(&self, step: &str, (turn, asked): (&[&str], &[String])) {
            let brief = self.briefs.borrow()[step].clone();
            let shown = brief.split('`').find(|it| it.starts_with("own-text "));
            let call = shown.expect("the call");
            let call = call.replace("<run>", &shell_quote(&self.host.dir()));
            let lines = run(&call).expect("the texts").lines;
            let text = one(&lines, "text ").expect("one text");
            let (pr, file) = text.split_once(' ').expect("its file");
            let new = fs::read_to_string(file).expect("the text") + "\nRewritten.\n";
            fs::write(file, new).expect("the new text");
            let more = format!(
                "{call} --pr {} --text {}",
                shell_quote(pr),
                shell_quote(file)
            );
            let lines = run(&more).expect("replaced").lines;
            println!("{}", lines.join("\n"));
            let did = format!("rewrite {step}");
            self.plot.lock().expect("the plot").calls.push(did);
            let request = one(asked, "request ").expect("its request");
            let done = one(&lines, "done_by: ").expect("how to hand back");
            let text = format!(
                "handback: 3\nrequest: {request}\nstep: {step}\nverdict: already-done\nmr: -\nhead: -\ndone_by: {done}\nend: handback\n"
            );
            self.ends_turn(step, (turn, asked), &text);
        }

        /// The owner does what the review asks it: its position, or a repair.
        fn answers(&self, step: &str, change: &Change, (turn, asked): (&[&str], &[String])) {
            let request = said(asked, "review request ");
            let evidence = said(asked, "review evidence ");
            let text = fs::read_to_string(evidence).expect("the request");
            println!("---- owner of {step}\n{text}\n----");
            self.plot.lock().expect("the plot").shows(step, &text);
            let is_repair = request.starts_with("repair-");
            let did = if is_repair {
                "repair"
            } else {
                "owner-position"
            };
            let did = format!("{did} {step}");
            self.plot.lock().expect("the plot").calls.push(did);
            let answer = if is_repair {
                let own = &change.own;
                let source = format!("lib/{step}.ex");
                let before = fs::read_to_string(own.join(&source)).expect("source");
                write(own, &source, &(before + "# It keeps both.\n"));
                commit(own, "Keep both orders");
                self.pushed(step, change);
                let head = git(own, &["rev-parse", "HEAD"]);
                let mut answer = String::new();
                for item in items(&text) {
                    let own = text
                        .split_once(&format!("\n## {item}. "))
                        .map_or("", |it| it.1);
                    let own = own.split("\n## ").next().unwrap_or_default();
                    let shown = match evidence_of(own, &source) {
                        it if it.starts_with("contract ") => [it.clone(), it.clone(), it],
                        _ => [
                            "run order twice: one was gone".to_owned(),
                            "test keeps_both: both are there".to_owned(),
                            format!("code {source}:1: nothing else keeps"),
                        ],
                    };
                    let no_test = match &shown[0] {
                        it if it.starts_with("contract ") => "no test: it is text\n",
                        _ => "",
                    };
                    let [failed, case, nearby] = shown;
                    let _ = write!(
                        answer,
                        "## {item}. fixed in {head}\nchange: it keeps both\nfailed: {failed}\ncase 1: {case}\nnearby: {nearby}\nrecovery: none: nothing is written\nelsewhere: the other callers: none\n{no_test}"
                    );
                }
                answer
            } else {
                wants(&text, "owner")
            };
            let file = change.own.with_file_name(format!("{step}-answer.md"));
            fs::write(&file, answer).expect("the answer");
            // The call that the request shows.
            let shown = said(asked, "review accepts ");
            println!("{shown}");
            let call = (shown.replace("<file>", &file.display().to_string())).replace(
                "<the clone of the change>",
                &change.own.display().to_string(),
            );
            self.reviews(&of_shell(&call).expect("a command"));
            self.hands_back(step, (turn, asked), &self.pr(change), Some(request));
        }

        /// The owner's call of `review-first`.
        fn reviews(&self, words: &[String]) {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let ImplementEpicCommand::ReviewFirst(args) = parsed(&words) else {
                panic!("{words:?}");
            };
            let root = self.host.root.clone();
            let effects = Effects {
                start: &|_, job, words, _| Ok(reviewers(&root, job, words)),
                ..NO_JOB
            };
            let done = review_first_at(&args, Some(&root), &effects).expect("the review");
            assert_eq!(done.code, 0, "{:?}", done.lines);
        }

        /// The owner writes the change of `step`, and hands its PR to its first review.
        fn opens(
            &self,
            step: &str,
            (id, described): (&str, &str),
            (turn, asked): (&[&str], &[String]),
        ) {
            let table = self.host.run.table().expect("table");
            let issue = table
                .get(step)
                .expect("a step")
                .issue
                .clone()
                .expect("an issue");
            let project = issue.split('#').next().expect("a project").to_owned();
            let at = self.at().join(&project);
            let served = at.join("served.git").display().to_string();
            git(&at, &["clone", "-q", &served, step]);
            let own = at.join(step);
            git(&own, &["checkout", "-q", "-b", step]);
            let text = format!("defmodule {step} do\n  def run, do: :ok\nend\n");
            write(&own, &format!("lib/{step}.ex"), &text);
            commit(&own, &format!("Build {step}"));
            let list = r#"{"read": ["CONTRIBUTING.md"], "checks": []}"#;
            write(&self.host.step_dir(step), "demanded.json", list);

            let number = self.next.replace(self.next.get() + 1);
            let change = Rc::new(Change {
                project,
                own,
                pr: Cell::new(Some(number)),
                owner: RefCell::new((id.to_owned(), described.to_owned())),
            });
            self.changes
                .borrow_mut()
                .insert(step.to_owned(), change.clone());
            let pr = self.pr(&change);
            let forge = &self.host.looped.world.forge;
            let title = format!("Build {step}");
            forge.add_change(&pr, step, &git(&change.own, &["rev-parse", "HEAD"]));
            let mut state = forge.state();
            let shown = state.changes.get_mut(&pr).expect("pr");
            title.clone_into(&mut shown.title);
            "It works.".clone_into(&mut shown.description);
            drop(state);
            write(&at, "pr.md", &format!("{title}\n\nIt works.\n"));
            self.pushed(step, &change);

            // The call that its brief shows.
            let brief = self.briefs.borrow()[step].clone();
            let shown = brief.split('`').find(|it| it.starts_with("review-first "));
            let call = (shown
                .expect("the call")
                .replace("<run>", &shell_quote(&self.host.dir())))
            .replace("<PRs>", &pr)
            .replace("<clone>", &change.own.display().to_string());
            self.reviews(&of_shell(&call).expect("a command"));
            self.hands_back(step, (turn, asked), &pr, None);
        }

        /// The owner's commits are at its PR, and CI is green there.
        fn pushed(&self, step: &str, change: &Change) {
            let own = &change.own;
            let number = change.pr.get().expect("a PR");
            let of_the_pr = match self.kind {
                ForgeKind::GitHub => format!("{step}:refs/pull/{number}/head"),
                ForgeKind::GitLab => format!("{step}:refs/merge-requests/{number}/head"),
            };
            for to in [step, &of_the_pr] {
                git(own, &["push", "-q", "origin", to]);
            }
            let base = git(own, &["rev-parse", "origin/main"]);
            let head = git(own, &["rev-parse", "HEAD"]);
            let (pr, project) = (self.pr(change), &change.project);
            let forge = &self.host.looped.world.forge;
            forge.script_checks(
                project,
                &head,
                vec![vec![check("mix", Conclusion::Success)]],
            );
            let mut state = forge.state();
            let shown = state.changes.get_mut(&pr).expect("pr");
            shown.head.clone_from(&head);
            shown.merge_base = Some(base.clone());
            shown.merge_base_head = Some(head.clone());
            let target = shown.base.clone();
            for target in [target, base.clone()] {
                let pair = format!("{project}:{target}:{head}");
                state.merge_bases.insert(pair, base.clone());
            }
            let file = format!("{project}:{head}:.gitlab-ci.yml");
            state.contents.insert(file, b"mix: {}".to_vec());
            let pipeline = FakePipeline {
                change: pr.clone(),
                project: project.clone(),
                sha: Some(head),
                git_ref: format!("refs/merge-requests/{number}/head"),
                ..FakePipeline::default()
            };
            let id = format!("77{number}");
            state.head_pipelines.insert(pr, id.clone());
            state.pipelines.insert(id, pipeline);
        }

        /// The owner hands `pr` back, after its answer to the review's `request` if one
        /// was due, by the forms in its brief and to where its turn says.
        fn hands_back(
            &self,
            step: &str,
            (turn, asked): (&[&str], &[String]),
            pr: &str,
            request: Option<&str>,
        ) {
            let brief = self.briefs.borrow()[step].clone();
            let own = self.changes.borrow()[step].own.clone();
            let head = git(&own, &["rev-parse", "HEAD"]);
            let fields = [
                ("request", one(asked, "request ").expect("its request")),
                ("mr", pr),
                ("head", &head),
                ("next", &next(&brief, request).expect("what comes next")),
            ];
            let text = hand_back(&brief, &fields).expect("a hand-back");
            self.ends_turn(step, (turn, asked), &text);
        }

        /// The owner's hand-back is `text`, and its account ends its turn.
        fn ends_turn(&self, step: &str, (turn, asked): (&[&str], &[String]), text: &str) {
            let brief = self.briefs.borrow()[step].clone();
            let file = Path::new(one(asked, "expects ").expect("where"));
            fs::write(file, text).expect("hand-back");
            self.host.after_given(step, file);
            let file = self.at().join(format!("{step}-account.md"));
            fs::write(&file, account(&brief).expect("its headings")).expect("account");
            let file = file.display().to_string();
            let form = account_turn(&self.host.root, &brief).expect("the account's command");
            // The run is that of this turn, which another session may have asked for; the
            // file is the owner's.
            let run = |words: &[&str]| words.iter().position(|it| *it == "--run").map(|at| at + 1);
            let mut words: Vec<&str> = form.iter().map(String::as_str).collect();
            let at = run(&words).expect("a run");
            words[at] = turn[run(turn).expect("a run")];
            for word in words.iter_mut().filter(|it| **it == "<file>") {
                *word = &file;
            }
            assert_eq!(words[..turn.len()], *turn);
            own_turn(&words).expect("the account");
        }
    }

    /// The map of `snapshot`, all of whose obligations hold.
    fn map(snapshot: &Snapshot, id: &Digest) -> String {
        let mut judged = Judged::open(snapshot, id);
        // Where the path is, and the commit that it was read at.
        let shown = |path: &str| {
            let of = |project: &str| path.starts_with(&format!("{}@", project.replace('/', "~")));
            let mut heads = snapshot.revisions.iter();
            let head = heads.find(|it| of(&it.project)).expect("its branch");
            let read_at = Answer::Found(vec![At {
                project: head.project.clone(),
                revision: head.head.to_string(),
            }]);
            (read_at, Answer::Found(vec![format!("{path}:1")]))
        };
        let changes = &snapshot.gathered.changes;
        // Of a landing that no commit is known for, and of none, any file of the tree.
        let any = format!("{}/lib/shop.ex", snapshot.revisions[0].tree());
        let path = |of: Option<&Landing>| {
            let path = of.and_then(|it| it.paths.first());
            path.map_or_else(|| any.clone(), |it| it.path.as_str().to_owned())
        };
        let ledger = &mut judged.ledger;
        for entry in &mut ledger.obligations {
            entry.status = Status::Satisfied;
            (entry.read_at, entry.code_evidence) = shown(&path(changes.first()));
            entry.test_evidence = entry.code_evidence.clone();
            entry.reason = String::new();
            // Such a landing leads from no criterion to its child.
            let first = changes.first();
            if first.is_none_or(|it| it.paths.is_empty()) {
                let child = first.map_or_else(
                    || Answer::None("nothing landed since the cycle before".to_owned()),
                    |it| Answer::Found(vec![it.child.clone()]),
                );
                judged.children.insert(entry.id.clone(), child);
            }
        }
        for item in inventory(snapshot, id.as_str()).items() {
            if ledger.coverage.iter().any(|it| it.items == item.id) {
                continue;
            }
            // An issue without criteria, as a repair is, owes what its title says.
            let mut whole = snapshot.criteria.iter().filter(|it| it.is_whole());
            let whole = whole.find(|it| item.id == format!("{}:title", it.source));
            if let Some(whole) = whole {
                let mut changes = changes.iter();
                let change = changes.find(|it| it.child == whole.source);
                let mut entry = ledger.obligations[0].clone();
                entry.id = format!("whole-{}", ledger.obligations.len());
                entry.requirement = item.text.trim().to_owned();
                (entry.read_at, entry.code_evidence) = shown(&path(change));
                entry.test_evidence = entry.code_evidence.clone();
                ledger.coverage.push(Covered {
                    items: item.id.clone(),
                    obligations: vec![entry.id.clone()],
                    excluded: None,
                });
                ledger.obligations.push(entry);
            } else {
                ledger.coverage.push(Covered {
                    items: item.id.clone(),
                    obligations: Vec::new(),
                    excluded: Some(Excluded {
                        kind: Why::Context,
                        reason: "it explains".to_owned(),
                    }),
                });
            }
        }
        judged.interfaces = Answer::None("it touches none".to_owned());
        serde_json::to_string(&judged).expect("a map")
    }

    /// The map `judged`, whose first obligation is what the carried `items` are about.
    fn about<'a>(judged: &str, items: impl Iterator<Item = &'a str>) -> String {
        let mut judged: Judged = serde_json::from_str(judged).expect("a map");
        let first = judged.ledger.obligations[0].id.clone();
        let entries = items.map(|it| (it.to_owned(), Answer::Found(vec![first.clone()])));
        judged.about.extend(entries);
        serde_json::to_string(&judged).expect("a map")
    }

    /// The form of a map in the driver's brief is one that the command reads.
    #[test]
    fn the_driver_is_shown_the_form_of_a_map() {
        let text = plugin_root().join("skills/implement-epic/references/v3/grand-driver.md");
        let text = fs::read_to_string(text).expect("the brief");
        let (_, form) = text.split_once("\n```json\n").expect("a form");
        let (form, _) = form.split_once("\n```\n").expect("its end");
        let judged: Judged = serde_json::from_str(form).expect("a map");
        assert_ne!(judged.interfaces.all(), []);
    }

    /// What the reviewers and the judge of an epic say.
    #[derive(Default)]
    pub(in super::super) struct Plot {
        pub finds: Vec<Find>,
        /// The checks that find no repair done, by their places.
        pub fails: Vec<&'static str>,
        /// The remedy for each harm, by a word of it. The first one offered for others.
        pub remedies: Vec<(&'static str, &'static str)>,
        /// How many owners were replaced, since they were lost.
        pub successors: usize,
        /// The steps whose owner the host can't wake, once each.
        pub lost: Vec<&'static str>,
        /// The host can't wake an agent whose turn has ended.
        pub waits: bool,
        /// The reviews whose judge gives no answer that can be used.
        pub unsorted: Vec<&'static str>,
        /// The review whose judge's first answer is refused, with these words in it.
        pub corrects: Option<(&'static str, &'static str)>,
        /// The programs whose every call fails.
        pub away: Vec<&'static str>,
        /// What no reviewer of the epic can examine, by a word of its line.
        pub unseen: Option<&'static str>,
        /// What was handed on is about what a landed PR says of itself: these words.
        pub told: &'static [&'static str],
        /// What the owner of a PR's words that are repaired again asks.
        pub asks: Option<&'static str>,
        /// The last repair of a child may stay unchecked: its rounds were used up.
        pub unchecked: bool,
        /// The jobs of steps end before those of the epic's review.
        pub steps_first: bool,
        /// What was done so far, and where: the reviewers' calls, the owners' answers
        /// and the landings.
        pub calls: Vec<String>,
        /// What each check of repairs read, by its place.
        pub read: BTreeMap<String, String>,
        /// How many answers of reviewers can be used.
        pub answers: usize,
    }

    impl Plot {
        /// A `text` on the review of `place`, for whoever has to answer it, has nothing
        /// that the judge discarded there.
        fn shows(&self, place: &str, text: &str) {
            let gone = self.finds.iter().filter(|it| it.at == place);
            let mut gone = gone.filter(|it| it.judged.starts_with("DISCARD"));
            assert!(!gone.any(|it| text.contains(it.title)), "{text}");
        }
    }

    /// A defect that every reviewer finds in one place.
    #[derive(Clone)]
    pub(in super::super) struct Find {
        /// `s1` for a child's review, `1-2` for the second round of the first cycle.
        pub at: &'static str,
        pub title: &'static str,
        /// Its file and line, below the tree.
        pub file: &'static str,
        /// What the judge says of it, after the claim's name.
        pub judged: &'static str,
        /// The security specialist reports it too, so that nobody else may read it.
        pub private: bool,
        /// Where the finder of a check says that it lies.
        pub reach: &'static str,
    }

    fn file(stage: &Path, name: &str) -> String {
        fs::read_to_string(stage.join(name)).unwrap_or_default()
    }

    fn marked(text: &str) -> String {
        format!(
            "<<<IMPLEMENT-EPIC-ANSWER\n{}\nIMPLEMENT-EPIC-ANSWER>>>\n",
            text.trim_end()
        )
    }

    /// The place of a review, by the staging directory of its call.
    fn place_of(stage: &Path) -> String {
        let at = stage.display().to_string();
        if let Some((_, rest)) = at.split_once("/steps/") {
            return rest.split('/').next().unwrap_or_default().to_owned();
        }
        let (_, of) = at.split_once("/epic-trees/").expect("a cycle's trees");
        let name = of.split('/').next().expect("a name");
        name.strip_prefix("cycle-").map_or_else(
            || name.split('.').next().expect("a name").to_owned(),
            // A cycle has one round.
            |cycle| format!("{cycle}-1"),
        )
    }

    /// The names of the items that `text` asks about, each once.
    fn items(text: &str) -> Vec<String> {
        let name = Regex::new(r"\b[A-Za-z0-9-]*R[0-9]+-B[0-9]{3}\b").expect("a pattern");
        // What stands before them is the form, with names of its own.
        let text = text.split_once("\n# The items\n").map_or(text, |it| it.1);
        let mut all: Vec<String> = Vec::new();
        // An item that was handed on ends with the name that its own review gave it.
        let own = |at: usize| !text[..at].ends_with('.');
        for one in name.find_iter(text).filter(|it| own(it.start())) {
            if !all.iter().any(|it| it == one.as_str()) {
                all.push(one.as_str().to_owned());
            }
        }
        all
    }

    /// What the title of a finding about a landed PR's words begins with. The file with
    /// those words comes after it.
    const OF_WORDS: &str = "The description in ";

    /// The evidence of the finding `title`.
    fn evidence_of(title: &str, otherwise: &str) -> String {
        let file = title.split_once(OF_WORDS);
        let file = file.and_then(|(_, rest)| rest.split_whitespace().next());
        let of_pr = title.contains("The description of the pull request");
        let file = file.or_else(|| of_pr.then_some("description"));
        file.map_or_else(
            || format!("code {otherwise}:1: it drops it"),
            |file| format!("contract {file}:1: it says it"),
        )
    }

    /// The position of `by` on each item of `request`: it is to be repaired.
    fn wants(request: &str, by: &str) -> String {
        let binding = request.lines().next().expect("binding");
        let mut text = format!("{binding}\n");
        for item in items(request) {
            let asked = request.split_once("\n# The items\n");
            let mut lines = asked.map_or(request, |it| it.1).lines();
            let title = lines.find(|it| it.contains(&format!("{item}. ")));
            let is_vital = title.is_some_and(|it| it.contains("Every order"));
            let severity = if is_vital { "critical" } else { "blocking" };
            if title.is_some_and(|it| it.contains("Nobody could examine")) {
                let _ = writeln!(
                    text,
                    "## {item}. not needed: nobody could examine it\nevidence: code lib/shop.ex:1: that is what it shows"
                );
                continue;
            }
            if title.is_some_and(|it| it.contains("hardly matters")) {
                let _ = writeln!(
                    text,
                    "## {item}. not needed: smaller\nevidence: code lib/shop.ex:1: nobody loses by it"
                );
                continue;
            }
            // What the PR says of itself is at fault, and not the code.
            let of_words = title.and_then(|it| it.split_once("The description"));
            let failure = of_words.map_or_else(
                || "the order is lost".to_owned(),
                |(_, rest)| format!("The description{rest}"),
            );
            // In a child's review the owner alone decides how.
            let way = if item.starts_with('R') {
                String::new()
            } else {
                format!("repair: as {by} says\n")
            };
            let _ = write!(
                text,
                "## {item}. repair {severity}\nfailure: {failure}\nrequired: it is kept\nproof: order twice\nevidence: {}\n{way}",
                evidence_of(title.unwrap_or_default(), "lib/shop.ex")
            );
        }
        marked(&text)
    }

    /// Each defect of `request` for the projects that its title speaks of: the
    /// library, both sides, or the shop itself.
    pub fn words(request: &str) -> String {
        let (_, rest) = request.split_once("\n# The projects\n").expect("some");
        let (projects, defects) = rest.split_once("\n# The defects\n").expect("some");
        let projects = projects.split("\n# ").next().expect("the projects");
        let projects = projects.lines().filter_map(|it| it.strip_prefix("- `"));
        let projects: Vec<&str> = projects.map(|it| it.trim_end_matches('`')).collect();
        let mut text = request.lines().next().expect("binding").to_owned() + "\n";
        for defect in defects.lines().filter_map(|it| it.strip_prefix("## ")) {
            let (name, title) = defect.split_once(". ").expect("a title");
            let of = match title {
                it if it.contains("both sides") => &projects[..],
                it if it.contains("the library") && projects.len() > 1 => &projects[1..],
                _ => &projects[..1],
            };
            for project in of {
                let tree = project.replace('/', "~");
                let _ = write!(
                    text,
                    "## {name} in {project}\ntitle: {title}\nfailure: the order is lost\nrequired: it is kept\ncase: two orders\nproof: order twice\nevidence: {}\nrepair: keep both\n",
                    evidence_of(title, &format!("{tree}@main/lib/shop.ex"))
                );
            }
        }
        marked(&text)
    }

    /// The judgment of what is left for a harm: one remedy is better, by `remedies`.
    fn weighs(request: &str, remedies: &[(&str, &str)]) -> String {
        let after = |heading: &str| -> &str {
            let rest = request.split_once(heading).map_or("", |(_, it)| it);
            rest.split("\n# ").next().unwrap_or_default()
        };
        let left = [after("# What has to go\n"), after("# What else is left\n")].concat();
        let headings = left.lines().filter_map(|it| it.strip_prefix("## "));
        let projects = headings.map(|it| it.rsplit_once(" in ").expect("a project").1);
        let projects = projects.map(|it| it.split(',').next().unwrap_or(it));
        let mut projects: Vec<&str> = projects.collect();
        projects.sort_unstable();
        projects.dedup();
        let options = after("# What you judge now\n").lines();
        let options = options.filter_map(|it| it.strip_prefix("- `")?.split('`').next());
        let options: Vec<&str> = options.collect();
        let landed = after("# The PRs that landed\n").lines();
        let landed = landed.filter_map(|it| it.strip_prefix("- ")?.split(' ').next());
        let landed: Vec<&str> = landed.collect();
        let wanted = remedies
            .iter()
            .find(|it| left.contains(it.0))
            .map(|it| it.1);
        let best = wanted
            .filter(|it| options.contains(it))
            .unwrap_or(options[0]);
        let mut text = request.lines().next().expect("binding").to_owned() + "\n";
        for option in options {
            if option == "document" {
                let criterion = after("# The exit criteria\n").split('`').nth(1);
                let criterion = criterion.expect("a criterion");
                let _ = writeln!(text, "## document\nremains: it stops\nunmet: {criterion}");
                for project in &projects {
                    let _ = writeln!(
                        text,
                        "## document in {project}\ntitle: An order is lost\neffect: it is lost\nmitigation: order again\nchanges: README.md"
                    );
                }
                continue;
            }
            if option != best {
                let _ = writeln!(text, "## {option}\njudgment: worse: no\nbreaks: all");
                continue;
            }
            let _ = writeln!(text, "## {option}\njudgment: better: yes\nbreaks: nothing");
            for project in &projects {
                let _ = writeln!(
                    text,
                    "## {option} in {project}\ntitle: {option} the order\ndo: change it\nchanges: lib/shop.ex"
                );
                for pr in landed
                    .iter()
                    .filter(|it| option == "revert" && it.starts_with(project))
                {
                    let _ = writeln!(text, "reverts: {pr}");
                }
            }
        }
        marked(&text)
    }

    /// What a reviewer says of the checks that the repository demands.
    const LISTS: &str = "## lists. holds: CONTRIBUTING.md:1 asks for no other";

    /// The answer of `program` to the call that is staged at `stage`, and to the one
    /// more question that stands at the end of its brief.
    fn reviewer(plot: &Mutex<Plot>, program: &str, stage: &Path) -> String {
        let brief = file(stage, "brief.md");
        let Some((own, _)) = brief.split_once("\n## One more question\n") else {
            return answer(
                &mut plot.lock().expect("the plot"),
                (program, stage),
                &brief,
            );
        };
        assert!(stage.join("demanded/brief.md").is_file());
        let own = answer(&mut plot.lock().expect("the plot"), (program, stage), own);
        let (own, _) = own
            .rsplit_once("\nIMPLEMENT-EPIC-ANSWER>>>")
            .expect("its end");
        format!("{own}\n{LISTS}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    /// A checker's answer to `form`: every repair as the plot has it, and what it finds
    /// beside them in the check `place` of the epic.
    fn checked(plot: &mut Plot, (place, stage): (&str, &Path), heads: &str, form: &str) -> String {
        let mut text = format!("heads: {heads}\n");
        let is_done = !plot.fails.contains(&place);
        let done = if is_done { "done" } else { "not done" };
        let names = form
            .lines()
            .filter_map(|it| it.strip_prefix("## ")?.split_once(". "));
        for (name, _) in names.filter(|it| !it.0.starts_with("new")) {
            let _ = writeln!(text, "## {name}. {done}: line 1 of {name}");
        }
        let is_epics = place.starts_with('@');
        let parts = ["brief.md", "settled.md", "own-1.patch", "own-2.patch"];
        let read = parts.map(|it| format!("# {it}\n{}", file(stage, it)));
        let words = stage.join("review/epic/changes");
        let words = fs::read_dir(words).into_iter().flatten();
        let words = words.map(|it| fs::read_to_string(it.expect("a file").path()));
        let words: String = words.map(Result::unwrap_or_default).collect();
        let read = format!("{}\n# What the PRs say\n{words}", read.concat());
        plot.read.insert(place.to_owned(), read);
        let revisions = file(stage, "revisions.md");
        let tree = revisions.lines().next().and_then(|it| it.split_once(". "));
        let tree = tree.map_or("", |it| it.1);
        let found: Vec<&Find> = plot
            .finds
            .iter()
            .filter(|it| is_epics && it.at == place)
            .collect();
        for (number, one) in (1..).zip(&found) {
            let _ = write!(
                text,
                "## new {number}. {}\nat: {tree}/{}\n{}\nSituation: two orders, case {number}\nExpected: both are kept\nActual: one is lost\nAssumption: none\nRepair: keep both\n",
                one.title, one.file, one.reach
            );
        }
        format!("{text}new: {}", found.len())
    }

    fn answer(plot: &mut Plot, (program, stage): (&str, &Path), brief: &str) -> String {
        let place = place_of(stage);
        let request = file(stage, "request.md");
        let mut says = |duty: &str| plot.calls.push(format!("{duty} {place} {program}"));
        plot.answers += 1;
        if !request.is_empty() {
            says("position");
            println!("---- {program} {place}\n{request}\n----");
            plot.shows(&place, &request);
            return if request.contains("\n# The harm `") {
                weighs(&request, &plot.remedies)
            } else {
                wants(&request, program)
            };
        }
        let claims = brief.lines().filter_map(|it| it.strip_prefix("## B"));
        let claims: Vec<&str> = claims
            .filter(|it| it.starts_with(|c: char| c.is_ascii_digit()))
            .collect();
        // The second call of a judge has its fault alone.
        let corrects = brief.starts_with("# Your last answer\n");
        assert!(
            !corrects
                || (plot.unsorted.contains(&place.as_str())
                    || plot.corrects.is_some_and(|(at, _)| at == place))
                    && !brief.contains("<<<IMPLEMENT-EPIC"),
            "{place}"
        );
        if corrects || !claims.is_empty() {
            says("sort");
            if plot.unsorted.contains(&place.as_str()) {
                plot.answers -= 1;
                return "It depends.".to_owned();
            }
            if let Some((_, words)) = plot.corrects.filter(|(at, _)| *at == place) {
                if !corrects {
                    plot.answers -= 1;
                    return format!("B001 | {words} | as {words} says");
                }
                // It has one claim, which the second brief doesn't repeat.
                let own = plot.finds.iter().find(|it| it.at == place);
                return format!("B001 | {}", own.expect("a claim").judged);
            }
            let judged = |claim: &&str| {
                let (number, title) = claim.split_once(' ').expect("a title");
                let known = plot.finds.iter().find(|it| title.contains(it.title));
                let known = known.unwrap_or_else(|| panic!("{claim}"));
                format!("B{number} | {}", known.judged)
            };
            return claims.iter().map(judged).collect::<Vec<_>>().join("\n");
        }
        let heads = brief
            .lines()
            .find_map(|it| it.trim().strip_prefix("heads: "));
        let heads = heads.expect("the heads");
        if brief.contains("## lists.") {
            says("confirm");
            return marked(&format!("heads: {heads}\n{LISTS}"));
        }
        let (_, form) = brief
            .rsplit_once("<<<IMPLEMENT-EPIC-ANSWER")
            .expect("a form");
        if form.contains("\nnew: ") {
            says("check");
            if place.starts_with("@repairs-") {
                has_messages(&stage.join("review/epic/changes"));
            }
            println!("---- {program} {place}\n{brief}\n----");
            return marked(&checked(plot, (&place, stage), heads, form));
        }
        says("search");
        println!("---- {program} searches {place}: {}", stage.display());
        // The first tree, by the line that tells what the epic changed in it.
        let tree = brief
            .lines()
            .find_map(|it| it.strip_prefix("- ")?.split_once(": before"));
        let tree = tree.map_or_else(String::new, |it| format!("{}/", it.0));
        let mut body = format!("heads: {heads}\n");
        let security = brief.contains("\nFocus on security.");
        let found = plot.finds.iter().filter(|it| it.at == place);
        let found: Vec<&Find> = found.filter(|it| it.private || !security).collect();
        for (number, one) in (1..).zip(&found) {
            let _ = write!(
                body,
                "### {number}. {}\nat: {tree}{}\nSituation: two orders\nExpected: both are kept\nActual: one is lost\nRules: none\nAssumption: none\nRepair: keep both\n",
                one.title, one.file
            );
        }
        if found.is_empty() {
            body += "result: none\n";
        }
        body += &examined(plot, stage, &tree);
        marked(&format!(
            "{body}read: lib/shop.ex\nfindings: {}",
            found.len()
        ))
    }

    /// What the answer says of each thing that it was to examine.
    fn examined(plot: &Plot, stage: &Path, tree: &str) -> String {
        let assigned = file(stage, "assigned.md");
        let Some((_, owed)) = assigned.split_once("## Examine\n") else {
            return String::new();
        };
        let mut all = vec!["## Examined\n".to_owned()];
        for line in owed.lines() {
            let number = line.split_once(": ").and_then(|it| it.0.parse::<u8>().ok());
            let Some(number) = number else {
                continue;
            };
            all.push(if plot.unseen.is_some_and(|it| line.contains(it)) {
                format!("{number}: unseen\nno file shows it\n")
            } else if line.contains("The item `") && !plot.told.is_empty() {
                says_of_itself(stage, number, plot.told)
            } else {
                format!(
                    "{number}: holds\ncode {tree}lib/shop.ex:1: it is\ntest {tree}lib/shop.ex:2: it is\n"
                )
            });
        }
        all.concat()
    }

    fn one_is_told(name: &str) -> bool {
        Path::new(name).extension().is_some_and(|it| it == "md")
    }

    /// Each landed PR stands in `dir` with the messages of its commits, a repair too.
    fn has_messages(dir: &Path) {
        let files = fs::read_dir(dir).expect("the PRs' words");
        let files = files.map(|it| it.expect("a file").file_name());
        let names = files.map(|it| it.to_string_lossy().into_owned());
        let names: Vec<String> = names.filter(|it| one_is_told(it)).collect();
        assert!(names.len() > 1, "{names:?}");
        for name in names {
            let text = file(dir, &name);
            // Or why there are none.
            let is_told = text.contains("\n# Commit ") || text.contains("\n# Its commits ");
            assert!(is_told, "{name}: {text}");
        }
    }

    /// The answer on the item `number`, which asks whether a landed PR says `words`.
    fn says_of_itself(stage: &Path, number: u8, words: &[&str]) -> String {
        let dir = stage.join("epic/changes");
        let files = fs::read_dir(&dir).into_iter().flatten();
        for one in files.map(|it| it.expect("a file").file_name()) {
            let name = one.to_string_lossy().into_owned();
            let text = file(&dir, &name);
            if one_is_told(&name) && words.iter().all(|it| text.contains(it)) {
                return format!("{number}: holds\ncontract epic/changes/{name}:1: it says so\n");
            }
        }
        format!("{number}: unseen\nno file has what the PR says\n")
    }

    impl Whole {
        /// Finish the epic, and check the whole run.
        pub fn finishes(&self) {
            self.closes();
            self.accounts();
        }

        /// Finish the epic by the text's own last steps.
        pub fn closes(&self) {
            self.closes_as("closed");
        }

        /// The same, where `finish` answers `word`.
        pub fn closes_as(&self, word: &str) {
            let dir = &self.host.run.dir;
            fs::write(dir.join("summary.md"), "All of it works.\n").expect("text");
            let form = "finish --handle <handle> --file <run>/summary.md";
            let done = self.by_the_text(form, &[]);
            let epic = self.host.looped.epic;
            assert_eq!(done[0], format!("{word} {epic}"));
            let end = self.goes();
            assert_eq!(end[0], "action end phase-done");
            assert!(Path::new(said(&end, "hand-back ")).is_file());
            assert!(!self.host.looped.world.forge.state().issues[epic].open);
        }
    }

    pub(in super::super) fn found(
        at: &'static str,
        title: &'static str,
        file: &'static str,
    ) -> Find {
        Find {
            at,
            title,
            file,
            judged: "KEEP | harm | lib/shop.ex:1 loses it",
            private: false,
            reach: "change: lib/shop.ex:1",
        }
    }

    /// Run an epic of `steps` to its closing: the run, and what was done, in order.
    fn at_its_end(
        kind: ForgeKind,
        steps: &[(&str, &str, &str)],
        plot: Plot,
    ) -> (Whole, Vec<String>) {
        ends(Whole::new(kind, steps, plot))
    }

    fn ends(whole: Whole) -> (Whole, Vec<String>) {
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        let calls = whole.plot.lock().expect("the plot").calls.clone();
        (whole, calls)
    }

    fn did(calls: &[String], what: &str) -> usize {
        calls.iter().filter(|it| it.starts_with(what)).count()
    }

    /// One child with one PR, and nobody finds anything.
    fn a_clean_epic(kind: ForgeKind) {
        let (whole, calls) = at_its_end(kind, &[("s1", names(kind).app, "")], Plot::default());
        whole.repetitions_are_seen();
        // The generic reviewer reads both areas of its duty, and five specialists do.
        assert_eq!(did(&calls, "search 1-1 "), 7, "{calls:?}");
        assert_eq!(did(&calls, "sort "), 0);
        assert_eq!(did(&calls, "land "), 1);
    }

    #[test]
    fn a_clean_epic_closes_on_github() {
        a_clean_epic(ForgeKind::GitHub);
    }

    #[test]
    fn a_clean_epic_closes_on_gitlab() {
        a_clean_epic(ForgeKind::GitLab);
    }

    /// A finding about what the first landed PR says of itself, whose first repair the
    /// check finds insufficient.
    fn of_a_text(kind: ForgeKind) -> Plot {
        let title = match kind {
            ForgeKind::GitHub => "The description in epic/changes/a~app+50.md tells it",
            ForgeKind::GitLab => "The description in epic/changes/g~app+50.md tells it",
        };
        Plot {
            finds: vec![found("1-1", title, "lib/s1.ex:1")],
            fails: vec!["@repairs-1"],
            ..Plot::default()
        }
    }

    /// A finding about what the landed PR says of itself, which is no code (#10685). Its
    /// owner replaces that text on the forge, opens no PR and asks nobody. The first
    /// check isn't content, so another child does it once more.
    fn a_text_of_a_landed_pr(kind: ForgeKind) {
        let n = names(kind);
        let plot = of_a_text(kind);
        let (whole, calls) = at_its_end(kind, &[("s1", n.app, ""), ("s2", n.lib, "s1")], plot);
        assert_eq!(did(&calls, "rewrite "), 2, "{calls:?}");
        assert_eq!(did(&calls, "land "), 2, "{calls:?}");
        let pr = format!("{}{}50", n.app, n.change);
        let state = whole.host.looped.world.forge.state();
        let said = &state.changes[&pr].description;
        assert_eq!(said, "It works.\nRewritten.\nRewritten.");
        drop(state);
        let waiting = fs::read_to_string(whole.host.run.path("waiting.tsv"));
        assert!(!waiting.unwrap_or_default().contains("question"));
        // Each check read the text as the forge had it then.
        let plot = whole.plot.lock().expect("the plot");
        let times = |place: &str| plot.read[place].matches("Rewritten.").count();
        assert_eq!((times("@repairs-1"), times("@repairs-2")), (1, 2));
    }

    #[test]
    fn a_text_of_a_landed_pr_is_repaired_on_github() {
        a_text_of_a_landed_pr(ForgeKind::GitHub);
    }

    #[test]
    fn a_text_of_a_landed_pr_is_repaired_on_gitlab() {
        a_text_of_a_landed_pr(ForgeKind::GitLab);
    }

    /// The owner of a repair that a check found insufficient has nothing to change and
    /// asks. The operator ends the step (#10700). That closes no finding: the next check
    /// looks at it again.
    fn the_operator_ends_a_repair(kind: ForgeKind) {
        let plot = Plot {
            asks: Some("Is it done?"),
            ..of_a_text(kind)
        };
        let n = names(kind);
        let whole = Whole::new(kind, &[("s1", n.app, ""), ("s2", n.lib, "s1")], plot);
        let dir = whole.host.run.dir.clone();
        *whole.halts.borrow_mut() = Box::new(move |it| {
            let of = it.strip_prefix("action judge ");
            let step = of.and_then(|it| it.split_once('.')).map_or("", |it| it.0);
            let text = fs::read_to_string(dir.join("steps").join(step).join("handback.md"));
            text.is_ok_and(|it| it.contains("Is it done?"))
        });
        let lines = whole.goes();
        *whole.halts.borrow_mut() = Box::new(|_| false);
        let (_, step) = lines[0].rsplit_once(' ').expect("a name");
        let step = step.split('.').next().expect("a step");

        // As the session's text has it.
        let end = |answer: &str| {
            let form = "step --handle <handle> done <step> --answer -";
            whole.by_the_text(
                form,
                &[
                    ("<step>", step),
                    ("--answer -", &format!("--answer {answer}")),
                ],
            )
        };
        let asked = end("-");
        let question = asked[0].split(' ').nth(1).expect("its ref").to_owned();
        let rows = whole.host.run.waiting().expect("waiting");
        let row = rows.iter().find(|it| it.reference == question);
        let input = Input {
            id: "one".to_owned(),
            asked: Some(format!("{question}: {}", row.expect("its row").why)),
            text: "end step".to_owned(),
        };
        let at = whole.host.looped.dir();
        record_answer_from(
            &at,
            &question,
            "end step",
            None,
            &[input],
            &Pace::fake(Host::now()),
        )
        .expect("an answer");
        assert_eq!(end(&question)[0], format!("step {step} done"));
        let checks = || {
            did(
                &whole.plot.lock().expect("the plot").calls,
                "check @repairs-2 ",
            )
        };
        assert_eq!(checks(), 0);

        let words = then(&whole.host.dir(), &lines, &[]).expect("what comes then");
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let lines = whole.goes_on(whole.host.call(&words));
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert_eq!(checks(), 2);
        whole.finishes();
        let table = whole.host.run.table().expect("table");
        let ended = table.get(step).expect("the step");
        assert!(ended.mr.is_empty(), "{ended:?}");
        let issue = ended.issue.clone().expect("its issue");
        let state = whole.host.looped.world.forge.state();
        let said = &state.issues[&issue].comments;
        let said: Vec<&str> = said.iter().map(|it| it.body.as_str()).collect();
        let said = said.join("\n");
        drop(state);
        assert!(
            said.contains(&format!("The operator ended step {step}")),
            "{said}"
        );
        assert!(!said.contains("with no change to make"), "{said}");
    }

    #[test]
    fn the_operator_ends_a_repair_on_github() {
        the_operator_ends_a_repair(ForgeKind::GitHub);
    }

    #[test]
    fn the_operator_ends_a_repair_on_gitlab() {
        the_operator_ends_a_repair(ForgeKind::GitLab);
    }

    /// A finding in the child's review, and one in the epic's own. The run is in a folder
    /// whose name a shell would take apart, and which reads like a round (#10670).
    fn a_finding_of_each_level(kind: ForgeKind) {
        let plot = Plot {
            finds: vec![
                found("s1", "The first order is lost", "lib/s1.ex:1"),
                found("1-1", "The second order is lost", "lib/s1.ex:2"),
            ],
            ..Plot::default()
        };
        let looped = Loop::in_folder(kind, ODD_FOLDER);
        let steps = [("s1", names(kind).app, "")];
        let (_, calls) = ends(Whole::over(looped, "whole_epic", &steps, plot));
        assert_eq!(did(&calls, "repair s1"), 1, "{calls:?}");
        assert_eq!(did(&calls, "land "), 2);
        assert_eq!(did(&calls, "check @repairs-1 "), 2);
    }

    #[test]
    fn a_finding_of_each_level_is_repaired_on_github() {
        a_finding_of_each_level(ForgeKind::GitHub);
    }

    #[test]
    fn a_finding_of_each_level_is_repaired_on_gitlab() {
        a_finding_of_each_level(ForgeKind::GitLab);
    }

    /// Two projects, three critical findings in the first round and one in the second
    /// cycle (#10655). The epic is searched twice. The third cycle repairs what the check
    /// before it left, and what that saw beside the repairs and is ultra-serious. Two
    /// harms are left after it: one of the library, and one on both sides. Each has its
    /// remedy.
    fn every_cycle_finds_something(kind: ForgeKind, remedies: [&'static str; 2]) {
        const SMALLER: [&str; 3] = [
            "The log is long",
            "The color hardly matters",
            "The name is odd",
        ];
        let n = names(kind);
        let beside = |title, reach| Find {
            reach,
            ..found("@repairs-2", title, "lib/shop.ex:1")
        };
        let plot = Plot {
            finds: vec![
                found("1-1", "Every order is lost", "lib/s1.ex:1"),
                found("1-1", "Every orderly page is lost", "lib/shop.ex:2"),
                found("1-1", "Every ordered list is lost", "lib/s1.ex:3"),
                found("2-1", "The order of the library is lost", "lib/s1.ex:2"),
                beside(
                    "Every order is lost on both sides",
                    "beside: data: lib/shop.ex:1 drops it",
                ),
                beside(SMALLER[0], "beside: smaller"),
                beside(SMALLER[1], "beside: data: lib/shop.ex:1 drops it"),
                Find {
                    judged: "DISCARD | minor | it is a name",
                    ..beside(SMALLER[2], "beside: unusable: nobody knows it")
                },
            ],
            fails: vec!["@repairs-2", "@repairs-3"],
            remedies: vec![("the library", remedies[0]), ("both sides", remedies[1])],
            ..Plot::default()
        };
        let steps = [("s1", n.app, ""), ("s2", n.lib, "s1")];
        let (whole, calls) = at_its_end(kind, &steps, plot);
        // The next child is told why the last repair wasn't enough (#10649), and so is
        // that of a repair which the resolution chose.
        let state = whole.host.looped.world.forge.state();
        for cycle in [2, 3] {
            let by = format!("by the check of the repairs of cycle {cycle}");
            let mut all = state
                .issues
                .values()
                .filter_map(|it| it.body.split_once(&by));
            // Nobody knows who can read a group's epic, so its words stay on the machine.
            let words = match kind {
                ForgeKind::GitHub => "line 1 of repair-",
                ForgeKind::GitLab => "stays on the machine of the review",
            };
            let is_told = all.any(|(_, why)| why.contains(words));
            assert!(is_told, "{cycle}: {:#?}", state.issues);
        }
        drop(state);
        for (what, times) in [
            ("search 1-1 ", 7),
            ("search 1-2 ", 0),
            ("search 2-1 ", 7),
            ("search 2-2 ", 0),
            ("search 3-1 ", 0),
            ("check @repairs-1 ", 2),
            ("check @repairs-2 ", 2),
            ("check @repairs-3 ", 2),
            ("land ", 12),
        ] {
            assert_eq!(did(&calls, what), times, "{what}: {calls:#?}");
        }
        // The third cycle froze and searched nothing.
        let jobs = whole.jobs.borrow();
        let mut third = jobs.iter().filter(|it| it.1.starts_with("@cycle-3:"));
        assert!(third.all(|it| it.1.contains("grand-check") || it.1.contains("grand-resolve")));
        // Its check got the problems with their conditions, and the changes since the last.
        let plot = whole.plot.lock().expect("the plot");
        let read = &plot.read["@repairs-3"];
        for part in [
            "This round establishes one thing",
            "`data`: it loses or damages data",
            "required: it is kept",
            "the exit criteria of the epic",
        ] {
            assert!(read.contains(part), "{part}: {read}");
        }
        let patch = read.split_once("# own-1.patch\n").expect("a patch").1;
        assert!(!patch.contains("+defmodule s1 "), "{patch}");
        assert!(patch.contains("+defmodule b"), "{patch}");
        assert!(!plot.read["@repairs-1"].contains("establishes one thing"));
        drop(plot);
        // The operator hears once of what is smaller, and the epic only that there is some.
        let summary = whole.host.run.read("summary.md");
        let state = whole.host.looped.world.forge.state();
        let epic = &state.issues[whole.host.looped.epic];
        let mut public: String = epic.comments.iter().map(|it| it.body.as_str()).collect();
        public += &state
            .issues
            .values()
            .map(|it| &*it.body)
            .collect::<String>();
        drop(state);
        let end = |it: &str| it.contains(" C2-V-F") && it.contains("; checked: ");
        let both = "Every order is lost on both sides";
        assert!(
            summary.lines().any(|it| it.contains(both) && end(it)),
            "{summary}"
        );
        for one in SMALLER {
            assert_eq!(summary.matches(one).count(), 1, "{summary}");
            assert!(!public.contains(one), "{one}: {public}");
        }
        assert!(public.contains("saw 3 smaller defects beside them"));
    }

    /// The check of cycle 1 leaves a defect, and cycle 2 finds it again (#10687). The
    /// child that repairs it lands after the freeze, and so the finding is its own. With
    /// `is_lost` the cycle's records are gone by then, as in the trial: the cycle is frozen
    /// anew, in code that has the repair, and the defect gets a second child.
    fn found_again_in_the_next_cycle(kind: ForgeKind, is_lost: bool) {
        let again = |at| found(at, "The order is lost", "lib/s1.ex:1");
        let plot = Plot {
            finds: vec![again("1-1"), again("2-1")],
            fails: vec!["@repairs-1"],
            steps_first: true,
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("found_again", kind, &steps, plot);
        if is_lost {
            const JOB: &str = "@cycle-2:grand-review-3";
            *whole.halts.borrow_mut() = Box::new(|it| it == JOB);
            let lines = whole.goes();
            assert!(lines[0].starts_with("action wait"), "{lines:?}");
            *whole.halts.borrow_mut() = Box::new(|_| false);
            let records = folder(&whole.host.run).join("cycle-2");
            fs::remove_dir_all(records).expect("lost");
            let failed = Outcome::with_code(vec!["it is lost".to_owned()], 1);
            whole.host.ended(JOB, &failed);
            let lines = whole.goes();
            assert_eq!(lines[0], "action end phase-done", "{lines:?}");
            // Its accounts have the cycle's agents twice.
            whole.closes();
        } else {
            whole = ends(whole).0;
        }
        let table = whole.host.run.table().expect("table");
        // The newest is the first.
        let repairs: Vec<&Step> = (table.steps.iter())
            .filter(|it| !repaired_by(it).is_empty())
            .collect();
        let names = |it: &&Step| {
            let all = repaired_by(it);
            all.iter().map(Reference::name).collect::<Vec<_>>()
        };
        let names: Vec<Vec<String>> = repairs.iter().map(names).collect();
        let state = whole.host.looped.world.forge.state();
        let said = |at: usize, earlier: usize| {
            let issue = |at: usize| repairs[at].issue.as_ref().expect("its issue");
            let by = &repairs[earlier].mr[0];
            let said = format!(
                "An earlier repair didn't hold, {}, by {by}.",
                issue(earlier)
            );
            state.issues[issue(at)].body.contains(&said)
        };
        if is_lost {
            assert_eq!(names, [["C2-R1-F1"], ["C1-V-F1"], ["C1-R1-F1"]]);
            assert!(said(0, 1) && said(0, 2) && said(1, 2));
        } else {
            assert_eq!(names, [vec!["C1-V-F1", "C2-R1-F1"], vec!["C1-R1-F1"]]);
            assert!(said(0, 1));
        }
        drop(state);
        let summary = whole.host.run.read("summary.md");
        let last = summary.lines().find(|it| it.contains(" C2-R1-F1 "));
        assert!(
            last.is_some_and(|it| it.ends_with("; checked: it holds")),
            "{summary}"
        );
    }

    #[test]
    fn a_defect_found_again_is_repaired_once_on_github() {
        found_again_in_the_next_cycle(ForgeKind::GitHub, false);
    }

    #[test]
    fn a_defect_found_again_is_repaired_once_on_gitlab() {
        found_again_in_the_next_cycle(ForgeKind::GitLab, false);
    }

    #[test]
    fn a_defect_found_again_is_repaired_anew_on_github() {
        found_again_in_the_next_cycle(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_defect_found_again_is_repaired_anew_on_gitlab() {
        found_again_in_the_next_cycle(ForgeKind::GitLab, true);
    }

    #[test]
    fn every_cycle_finds_something_on_github() {
        every_cycle_finds_something(ForgeKind::GitHub, ["smaller", "document"]);
    }

    #[test]
    fn every_cycle_finds_something_on_gitlab() {
        every_cycle_finds_something(ForgeKind::GitLab, ["revert", "off"]);
    }

    /// Codex answers no call, so Opus stands in for Astra. The child changes who
    /// may log in, and its owner is lost before its repair. The epic's review has a
    /// finding that only the owner of its repair may read.
    fn with_a_stand_in_and_a_successor(kind: ForgeKind) {
        const SECRET: &str = "The password is printed";
        let plot = Plot {
            finds: vec![
                found("auth", "The first login is lost", "lib/auth.ex:1"),
                Find {
                    private: true,
                    ..found("1-1", SECRET, "lib/auth.ex:2")
                },
            ],
            // Nobody reads on a forge why the repair of that one wasn't enough (#10649).
            fails: vec!["@repairs-1"],
            away: vec!["codex"],
            lost: vec!["auth"],
            successors: 1,
            ..Plot::default()
        };
        let (whole, calls) = at_its_end(kind, &[("auth", names(kind).app, "")], plot);
        assert!(!calls.iter().any(|it| it.ends_with(" codex")), "{calls:?}");
        // Two generic reviewers search the child, and one of them checks its repair.
        assert_eq!(did(&calls, "search auth "), 2, "{calls:?}");
        assert_eq!(did(&calls, "check auth "), 1);
        assert_eq!(did(&calls, "land "), 3);
        let state = whole.host.looped.world.forge.state();
        let mut public: Vec<String> = Vec::new();
        for issue in state.issues.values() {
            public.extend([issue.title.clone(), issue.body.clone()]);
            public.extend(issue.comments.iter().map(|it| it.body.clone()));
        }
        for change in state.changes.values() {
            public.extend([change.title.clone(), change.description.clone()]);
            public.extend(change.comments.iter().map(|it| it.body.clone()));
        }
        drop(state);
        let why = "line 1 of repair-1";
        let told = (public.iter()).find(|it| it.contains(SECRET) || it.contains(why));
        assert_eq!(told, None);
        let private = fs::read_dir(whole.host.run.dir.join("steps")).expect("steps");
        let private = private.map(|it| it.expect("a step").path().join("private-C1-V-F1.md"));
        let private: Vec<String> = private
            .filter_map(|it| fs::read_to_string(it).ok())
            .collect();
        assert_eq!(private.len(), 1);
        assert!(private[0].contains(SECRET) && private[0].contains(why));
    }

    #[test]
    fn a_stand_in_and_a_successor_close_an_epic_on_github() {
        with_a_stand_in_and_a_successor(ForgeKind::GitHub);
    }

    #[test]
    fn a_stand_in_and_a_successor_close_an_epic_on_gitlab() {
        with_a_stand_in_and_a_successor(ForgeKind::GitLab);
    }

    /// The host can't wake an agent, so each owner and driver stays in its turn. One
    /// child's review leaves nothing after its sorting. The judge of the epic's round
    /// gives no answer, so that each claim there is a finding.
    fn with_a_host_that_waits(kind: ForgeKind) {
        let gone = |at, title| Find {
            judged: "DISCARD | minor | it is a name",
            ..found(at, title, "lib/shop.ex:1")
        };
        let plot = Plot {
            finds: vec![
                found("s1", "The first order is lost", "lib/s1.ex:1"),
                gone("s1", "The name is long"),
                gone("s2", "The name is short"),
                found("1-1", "The second order is lost", "lib/s1.ex:2"),
            ],
            waits: true,
            unsorted: vec!["1-1"],
            corrects: Some(("s2", "private-name")),
            ..Plot::default()
        };
        let app = names(kind).app;
        let (whole, calls) = at_its_end(kind, &[("s1", app, ""), ("s2", app, "s1")], plot);
        // A child's refused answer is told like the epic's, and no word of it.
        assert_eq!(did(&calls, "sort s2"), 2, "{calls:#?}");
        whole.tells_no_word("private-name");
        let acts = whole.acts.borrow().clone();
        assert!(!acts.iter().any(|it| it.starts_with("wake ")), "{acts:?}");
        for (what, times) in [
            ("repair s1", 1),
            ("owner-position s2", 0),
            ("repair s2", 0),
            ("check @repairs-1 ", 2),
            ("land ", 3),
        ] {
            assert_eq!(did(&calls, what), times, "{what}: {calls:#?}");
        }
    }

    #[test]
    fn a_host_that_waits_closes_an_epic_on_github() {
        with_a_host_that_waits(ForgeKind::GitHub);
    }

    #[test]
    fn a_host_that_waits_closes_an_epic_on_gitlab() {
        with_a_host_that_waits(ForgeKind::GitLab);
    }
}
