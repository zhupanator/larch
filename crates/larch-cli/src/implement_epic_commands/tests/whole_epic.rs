//! Whole epics of protocol 3 (#9576), on both fake forges: the packaged plugin
//! without `/implement` drives them from the first child to the closing. The host
//! here does only what an action's lines say. What owners, the driver and the
//! reviewers judge is played, and every job runs as its own words say.
#[cfg(test)]
mod whole_epic_tests {
    use super::super::{
        check,
        loop_ledger::loop_ledger_tests::Loop,
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, parsed, verb},
        whole_run::{panel::FakePanel, scenario_k::install},
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome,
        advancing::{Ports, advance_at},
        bindings::{set_test_processes, set_test_var, test_processes},
        epic_snapshot::of_cycle,
        evidence_gate::TEST_DEMANDS,
        handles::{Holder, expand, make},
        programs::set_test_programs,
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
            advance::HEADINGS,
            ci::Conclusion,
            epic_snapshot::{
                Snapshot,
                map::{Judged, inventory},
            },
            forge::{Branch, DefaultCi, ForgeKind},
            requests::Request,
            table::{StateTable, Step, StepKind},
        },
        review_engine::{
            ledger::{Answer, At, Covered, Excluded, Kind as Why, Status},
            subject::Digest,
        },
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
    struct Machine {
        panel: FakePanel,
    }

    impl ExternalProcessRunner for Machine {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            stop: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            if matches!(request.program(), ExternalProgram::Git(_)) {
                return Box::pin(
                    async move { RecordedGit::new("whole_epic").run(request, stop).await },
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
    struct Change {
        project: String,
        own: PathBuf,
        pr: Cell<Option<u32>>,
        /// The owner's agent and what it is described as.
        owner: RefCell<(String, String)>,
    }

    struct Whole {
        host: Host,
        kind: ForgeKind,
        plot: Arc<Mutex<Plot>>,
        changes: RefCell<BTreeMap<String, Rc<Change>>>,
        /// The number of the PR that is opened next.
        next: Cell<u32>,
        /// The actions given, but for waits.
        acts: RefCell<Vec<String>>,
        jobs: RefCell<Vec<String>>,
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
        let words = call.split(' ').map(OsString::from).collect();
        let words = expand(words).unwrap_or_else(|why| panic!("{call}: {why}"));
        let words = words.iter().map(|it| it.to_str().expect("text"));
        verb(&words.collect::<Vec<_>>())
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
        fn new(kind: ForgeKind, steps: &[(&str, &str, &str)], plot: Plot) -> Self {
            let looped = Rc::new(Loop::new(kind));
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
                panel: FakePanel::new(&looped.world.scratch().join("panel")),
            });
            let plot = Arc::new(Mutex::new(plot));
            let own = plot.clone();
            let says = move |program: &str, stage: &Path| Some(reviewer(&own, program, stage));
            machine.panel.answer_by(says);
            set_test_programs(machine.clone());
            set_test_var("PATH", &machine.panel.path());
            TEST_DEMANDS.set(Some(Arc::new(confirming::demands)));
            let run = Host::session(&looped, 1, None);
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
                kind,
                plot,
                changes: RefCell::default(),
                next: Cell::new(50),
                acts: RefCell::default(),
                jobs: RefCell::default(),
            }
        }

        fn at(&self) -> PathBuf {
            self.host.looped.world.scratch().join("git")
        }

        fn pr(&self, change: &Change) -> String {
            let number = change.pr.get().expect("a PR");
            format!("{}{}{number}", change.project, names(self.kind).change)
        }

        /// Do what the command asks for until the session ends: the lines of its end.
        fn goes(&self) -> Vec<String> {
            let mut lines = self.host.call(&[]);
            for _ in 0..200 {
                println!("{}", lines.join("\n"));
                let act = lines[0].strip_prefix("action ").expect("an action");
                let (kind, name) = act.split_once(' ').expect("a name");
                if kind != "wait" {
                    self.acts.borrow_mut().push(act.to_owned());
                }
                match kind {
                    "end" => return lines,
                    "wait" => self.runs_jobs(),
                    // The answer brings the next action.
                    "start" | "wake" => {
                        lines = self.agent(name, &lines);
                        continue;
                    }
                    "record" => {
                        let call = said(&lines, "command ");
                        verb(&call.split(' ').collect::<Vec<_>>()).expect("recorded");
                    }
                    "judge" => self.judges(name, &lines),
                    _ => panic!("{lines:?}"),
                }
                lines = self.host.call(&[]);
            }
            panic!("it never ends: {:?}", self.acts.borrow());
        }

        /// The session's text, as it is installed.
        fn text(&self) -> String {
            let text = "skills/implement-epic/references/v3/session.md";
            fs::read_to_string(Path::new(&self.host.root).join(text)).expect("the text")
        }

        /// Run the command that the session's text gives as `form`, with `given` in the
        /// places it leaves open.
        fn by_the_text(&self, form: &str, given: &[(&str, &str)]) -> Vec<String> {
            let text = self.text();
            assert!(text.contains(&format!("`{form}`")), "no `{form}`");
            let dir = self.host.dir();
            let session = Holder::Session(self.host.run.session().0);
            let handle = make(&self.host.run, None, session).expect("a handle");
            let mut call = form.replace("<handle>", &handle).replace("<run>", &dir);
            for (open, word) in given {
                call = call.replace(open, word);
            }
            assert!(!call.contains('<'), "{call}");
            let done = by_handle(&call).unwrap_or_else(|why| panic!("{call}: {why}"));
            println!("{call}\n{}", done.lines.join("\n"));
            done.lines
        }

        /// What only the session can decide.
        fn judges(&self, name: &str, lines: &[String]) {
            // What the review says happened: the text tells what each word means.
            if name.starts_with('@') && !name.contains(':') {
                let text = self.text();
                for why in lines[1..].iter().filter_map(|it| it.strip_prefix("why ")) {
                    let word = why.split_whitespace().next().expect("a word");
                    assert!(text.contains(&format!("`{word}`")), "{why}");
                }
                return;
            }
            match said(lines, "why ") {
                why if why == format!("close {name}") => {
                    self.by_the_text("step --handle <handle> close <step>", &[("<step>", name)]);
                }
                _ => panic!("{lines:?}"),
            }
        }

        /// Do what each live job does, and end it.
        fn runs_jobs(&self) {
            for (name, words) in self.host.live_jobs() {
                let words = called(&self.host.root, &words);
                self.jobs.borrow_mut().push(name.clone());
                let done = match words[0] {
                    "advance" => self.advance(&words),
                    "land" => self.land(&name, &words),
                    _ => {
                        let hosts = test_processes();
                        set_test_processes(None);
                        let done = verb(&words);
                        set_test_processes(hosts);
                        done
                    }
                };
                let done = done.unwrap_or_else(|why| panic!("{name}: {why}"));
                println!("{name}: {}\n{}", done.code, done.lines.join("\n"));
                self.host.ended(&name, &done);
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
            let hook = move || {
                git(&pushed, &["push", "-q", "origin", "merged:main"]);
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
            done
        }

        /// The agent of the request `name` does its work. What the session is told
        /// meanwhile, once it has started that agent.
        fn agent(&self, name: &str, lines: &[String]) -> Vec<String> {
            let (key, _) = Request::named(name).expect("a request");
            let is_new = lines[0].starts_with("action start ");
            let (id, described) = if is_new {
                let number = self.acts.borrow().len();
                assert!(
                    ["model ", "prompt "]
                        .iter()
                        .all(|it| !said(lines, it).is_empty())
                );
                (
                    format!("id-{number}"),
                    said(lines, "description ").to_owned(),
                )
            } else {
                assert!(!said(lines, "say ").is_empty());
                let id = said(lines, "agent ").to_owned();
                let known = self
                    .changes
                    .borrow()
                    .get(key)
                    .map(|it| it.owner.borrow().1.clone());
                (id, known.unwrap_or_else(|| format!("{key} own")))
            };
            self.host.agent(&id, &described, Says::Working);
            let after = self.host.call(&["--started", name, "--agent", &id]);
            // Its work takes it a while, for which nobody waits here.
            let dir = self.host.step_dir(key);
            let mut request = requests_of(&dir).expect("requests").pop().expect("one");
            request.given = request.given.map(|given| given - 5);
            save(&dir, &request).expect("request");
            if key.starts_with('@') {
                // Its command is in its brief at first, and then in each wake.
                let told = if is_new {
                    fs::read_to_string(said(lines, "brief ")).expect("the brief")
                } else {
                    said(lines, "say ").to_owned()
                };
                self.driver(key, &told);
            } else {
                self.owner(key, (&id, &described));
            }
            self.host.agent(&id, &described, Says::Ended);
            after
        }

        /// The driver answers all that its turn shows.
        fn driver(&self, key: &str, told: &str) {
            let cycle = key.strip_prefix("@cycle-").expect("a cycle");
            let call = Regex::new(r"grand-turn --handle [^\s`]+").expect("a pattern");
            let call = call.find(told).expect("its command").as_str();
            for _ in 0..9 {
                let turn = by_handle(call).expect("grand-turn").lines;
                println!("{}", turn.join("\n"));
                let Some(ask) = turn.iter().find_map(|it| it.strip_prefix("ask ")) else {
                    return;
                };
                let (question, file) = ask.split_once(' ').expect("a file");
                let request = fs::read_to_string(file).expect("the question");
                println!("{request}");
                let answer = self.judged(cycle, question, &request);
                let file = self.at().join("driver-answer");
                fs::write(&file, answer).expect("answer");
                let taken = format!("{call} --answer {question} --file {}", file.display());
                let taken = by_handle(&taken);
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
                    let all: String = all.map(|it| format!("## {it}. as 2\n")).collect();
                    marked(&format!("{binding}\n{all}"))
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

        fn owner(&self, step: &str, (id, described): (&str, &str)) {
            let asked = verb(&["owner-turn", "--run", &self.host.dir(), "--step", step]);
            let asked = asked.expect("owner-turn").lines;
            println!("{}", asked.join("\n"));
            let known = self.changes.borrow().get(step).cloned();
            let Some(change) = known else {
                return self.opens(step, (id, described));
            };
            change.owner.replace((id.to_owned(), described.to_owned()));
            self.answers(step, &change, &asked);
        }

        /// The owner does what the review asks it: its position, or a repair.
        fn answers(&self, step: &str, change: &Change, asked: &[String]) {
            let request = said(asked, "review request ");
            let evidence = said(asked, "review evidence ");
            let text = fs::read_to_string(evidence).expect("the request");
            println!("---- owner of {step}\n{text}\n----");
            let answer = if request.starts_with("repair-") {
                let own = &change.own;
                let source = format!("lib/{step}.ex");
                let before = fs::read_to_string(own.join(&source)).expect("source");
                write(own, &source, &(before + "# It keeps both.\n"));
                commit(own, "Keep both orders");
                self.pushed(step, change);
                let head = git(own, &["rev-parse", "HEAD"]);
                let mut answer = String::new();
                for item in items(&text) {
                    let _ = write!(
                        answer,
                        "## {item}. fixed in {head}\nchange: it keeps both\nfailed: run order twice: one was gone\ncase 1: test keeps_both: both are there\nnearby: code {source}:1: nothing else keeps\nrecovery: none: nothing is written\nelsewhere: the other callers: none\n"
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
            let words: Vec<&str> = call.split(' ').collect();
            let at = words
                .iter()
                .position(|it| *it == "review-first")
                .expect("the verb");
            self.reviews(&words[at..]);
            self.hands_back(step, &self.pr(change), "round 1 check");
        }

        /// The owner's call of `review-first`.
        fn reviews(&self, words: &[&str]) {
            let ImplementEpicCommand::ReviewFirst(args) = parsed(words) else {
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
        fn opens(&self, step: &str, (id, described): (&str, &str)) {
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
            let brief = self.host.step_dir(step).join("brief-own.md");
            let brief = fs::read_to_string(brief).expect("the brief");
            let shown = brief.split('`').find(|it| it.starts_with("review-first "));
            let call = (shown.expect("the call").replace("<run>", &self.host.dir()))
                .replace("<PRs>", &pr)
                .replace("<clone>", &change.own.display().to_string());
            let words: Vec<&str> = call.split(' ').collect();
            self.reviews(&words);
            self.hands_back(step, &pr, "first review");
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

        /// The owner hands `pr` back with `next`, by the form in its brief.
        fn hands_back(&self, step: &str, pr: &str, next: &str) {
            let dir = self.host.step_dir(step);
            let request = requests_of(&dir).expect("requests").pop().expect("one");
            let own = self.changes.borrow()[step].own.clone();
            let head = git(&own, &["rev-parse", "HEAD"]);
            let text = format!(
                "handback: 3\nrequest: {}\nstep: {step}\nverdict: more\nmr: {pr}\nhead: {head}\nnext: {next}\nend: handback\n",
                request.name(),
            );
            let file = dir.join("handback.md");
            fs::write(&file, text).expect("hand-back");
            self.host.after_given(step, &file);
            let account = HEADINGS
                .map(|heading| format!("## {heading}\nnone\n"))
                .concat();
            let file = own.with_file_name(format!("{step}-account.md"));
            fs::write(&file, account).expect("account");
            let (run, file) = (self.host.dir(), file.display().to_string());
            let words = [
                "owner-turn",
                "--run",
                &run,
                "--step",
                step,
                "--account",
                &file,
            ];
            verb(&words).expect("the account");
        }
    }

    /// The map of `snapshot`, all of whose obligations hold.
    fn map(snapshot: &Snapshot, id: &Digest) -> String {
        let mut judged = Judged::open(snapshot, id);
        let path = |line: &str| {
            let change = &snapshot.gathered.changes[0];
            vec![format!("{}{line}", change.paths[0].path.as_str())]
        };
        let ledger = &mut judged.ledger;
        for entry in &mut ledger.obligations {
            entry.status = Status::Satisfied;
            entry.read_at = Answer::Found(vec![At {
                project: snapshot.revisions[0].project.clone(),
                revision: snapshot.revisions[0].head.to_string(),
            }]);
            entry.code_evidence = Answer::Found(path(":1"));
            entry.test_evidence = entry.code_evidence.clone();
            entry.reason = String::new();
        }
        for item in inventory(snapshot, id.as_str()).items() {
            if ledger.coverage.iter().any(|it| it.items == item.id) {
                continue;
            }
            // An issue without criteria, as a repair is, owes what its title says.
            let mut whole = snapshot.criteria.iter().filter(|it| it.is_whole());
            let whole = whole.find(|it| item.id == format!("{}:title", it.source));
            if let Some(whole) = whole {
                let mut changes = snapshot.gathered.changes.iter();
                let change = changes.find(|it| it.child == whole.source).expect("landed");
                let project = whole.source.split('#').next().expect("a project");
                let mut heads = snapshot.revisions.iter();
                let head = heads.find(|it| it.project == project).expect("its branch");
                let mut entry = ledger.obligations[0].clone();
                entry.id = format!("whole-{}", ledger.obligations.len());
                entry.requirement = item.text.trim().to_owned();
                entry.read_at = Answer::Found(vec![At {
                    project: project.to_owned(),
                    revision: head.head.to_string(),
                }]);
                let path = format!("{}:1", change.paths[0].path.as_str());
                entry.code_evidence = Answer::Found(vec![path]);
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

    /// What the reviewers and the judge of an epic say.
    #[derive(Default)]
    struct Plot {
        finds: Vec<Find>,
        /// The checks that find no repair done, by their places.
        fails: Vec<&'static str>,
        /// The remedy for each harm, by a word of it. The first one offered for others.
        remedies: Vec<(&'static str, &'static str)>,
        /// The calls so far: what for, and where.
        calls: Vec<String>,
    }

    /// A defect that every reviewer finds in one place.
    #[derive(Clone)]
    struct Find {
        /// `s1` for a child's review, `1-2` for the second round of the first cycle.
        at: &'static str,
        title: &'static str,
        /// Its file and line, below the tree.
        file: &'static str,
        /// What the judge says of it, after the claim's name.
        judged: &'static str,
        /// The security specialist reports it too, so that nobody else may read it.
        private: bool,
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
        let trees = stage.ancestors().find(|it| it.ends_with("trees"));
        let own = trees.and_then(Path::parent).expect("a cycle's folder");
        // A check keeps its trees one folder further down.
        let own = if own.ends_with("frozen") {
            own.parent().expect("a check's folder")
        } else {
            own
        };
        let name = own.file_name().expect("a name").to_string_lossy();
        let Some(cycle) = name.strip_prefix("cycle-") else {
            return name.into_owned();
        };
        let round = (1..9).rfind(|it| own.join(format!("round-{it}")).is_dir());
        format!("{cycle}-{}", round.unwrap_or(1))
    }

    /// The names of the items that `text` asks about, each once.
    fn items(text: &str) -> Vec<String> {
        let name = Regex::new(r"\b[A-Za-z0-9-]*R[0-9]+-B[0-9]{3}\b").expect("a pattern");
        // What stands before them is the form, with names of its own.
        let text = text.split_once("\n# The items\n").map_or(text, |it| it.1);
        let mut all: Vec<String> = Vec::new();
        for one in name.find_iter(text) {
            if !all.iter().any(|it| it == one.as_str()) {
                all.push(one.as_str().to_owned());
            }
        }
        all
    }

    /// The position of `by` on each item of `request`: it is to be repaired.
    fn wants(request: &str, by: &str) -> String {
        let binding = request.lines().next().expect("binding");
        let mut text = format!("{binding}\n");
        for item in items(request) {
            let title = request.lines().find(|it| it.contains(&format!("{item}. ")));
            let is_vital = title.is_some_and(|it| it.contains("Every order"));
            let severity = if is_vital { "critical" } else { "blocking" };
            // In a child's review the owner alone decides how.
            let way = if item.starts_with('R') {
                String::new()
            } else {
                format!("repair: as {by} says\n")
            };
            let _ = write!(
                text,
                "## {item}. repair {severity}\nfailure: the order is lost\nrequired: it is kept\nproof: order twice\nevidence: code lib/shop.ex:1: it drops it\n{way}"
            );
        }
        marked(&text)
    }

    /// Each defect of `request` for the projects that its title speaks of: the
    /// library, both sides, or the shop itself.
    fn words(request: &str) -> String {
        let (_, rest) = request.split_once("\n# The projects\n").expect("some");
        let (projects, defects) = rest.split_once("\n# The defects\n").expect("some");
        let projects = projects.lines().filter_map(|it| it.strip_prefix("- `"));
        let projects: Vec<&str> = projects.map(|it| it.trim_end_matches('`')).collect();
        let mut text = request.lines().next().expect("binding").to_owned() + "\n";
        for defect in defects.lines().filter_map(|it| it.strip_prefix("## ")) {
            let (name, title) = defect.split_once(". ").expect("a title");
            let of = match title {
                it if it.contains("both sides") => &projects[..],
                it if it.contains("the library") => &projects[1..],
                _ => &projects[..1],
            };
            for project in of {
                let tree = project.replace('/', "~");
                let _ = write!(
                    text,
                    "## {name} in {project}\ntitle: An order is lost\nfailure: the order is lost\nrequired: it is kept\ncase: two orders\nproof: order twice\nevidence: code {tree}@main/lib/shop.ex:1: it drops it\nrepair: keep both\n"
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

    /// The answer of `program` to the call that is staged at `stage`.
    fn reviewer(plot: &Mutex<Plot>, program: &str, stage: &Path) -> String {
        let brief = file(stage, "brief.md");
        let place = place_of(stage);
        let mut plot = plot.lock().expect("the plot");
        let mut says = |duty: &str| plot.calls.push(format!("{duty} {place} {program}"));
        let request = file(stage, "request.md");
        if !request.is_empty() {
            says("position");
            println!("---- {program} {place}\n{request}\n----");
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
        if !claims.is_empty() {
            says("sort");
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
            return marked(&format!(
                "heads: {heads}\n## lists. holds: CONTRIBUTING.md:1 asks for no other"
            ));
        }
        let (_, form) = brief
            .rsplit_once("<<<IMPLEMENT-EPIC-ANSWER")
            .expect("a form");
        if form.contains("\nnew: ") {
            says("check");
            println!("---- {program} {place}\n{brief}\n----");
            let mut text = format!("heads: {heads}\n");
            let is_done = !plot.fails.contains(&place.as_str());
            let done = if is_done { "done" } else { "not done" };
            let names = form
                .lines()
                .filter_map(|it| it.strip_prefix("## ")?.split_once(". "));
            for (name, _) in names.filter(|it| !it.0.starts_with("new")) {
                let _ = writeln!(text, "## {name}. {done}: line 1 of {name}");
            }
            return marked(&(text + "new: 0"));
        }
        says("search");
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
        let assigned = file(stage, "assigned.md");
        if let Some((_, owed)) = assigned.split_once("## Examine\n") {
            body += "## Examined\n";
            for line in owed.lines() {
                if let Some(number) = line.split_once(": ").and_then(|it| it.0.parse::<u8>().ok()) {
                    let _ = write!(
                        body,
                        "{number}: holds\ncode {tree}lib/shop.ex:1: it is\ntest {tree}lib/shop.ex:2: it is\n"
                    );
                }
            }
        }
        marked(&format!(
            "{body}read: lib/shop.ex\nfindings: {}",
            found.len()
        ))
    }

    impl Whole {
        /// Finish the epic by the text's own last steps.
        fn finishes(&self) {
            let dir = &self.host.run.dir;
            fs::write(dir.join("summary.md"), "All of it works.\n").expect("text");
            let form = "finish --handle <handle> --file <run>/summary.md";
            let done = self.by_the_text(form, &[]);
            let epic = self.host.looped.epic;
            assert_eq!(done[0], format!("closed {epic}"));
            let end = self.goes();
            assert_eq!(end[0], "action end phase-done");
            assert!(Path::new(said(&end, "hand-back ")).is_file());
            assert!(!self.host.looped.world.forge.state().issues[epic].open);
        }
    }

    #[test]
    fn an_epic_of_one_clean_child_closes() {
        for kind in KINDS {
            let n = names(kind);
            let whole = Whole::new(kind, &[("s1", n.app, "")], Plot::default());
            let lines = whole.goes();
            assert_eq!(lines[0], "action end phase-done", "{lines:?}");
            whole.finishes();
            println!("{:#?}", whole.plot.lock().expect("plot").calls);
        }
    }

    #[test]
    fn a_finding_of_each_level() {
        let finds = vec![
            Find {
                at: "s1",
                title: "The first order is lost",
                file: "lib/s1.ex:1",
                judged: "KEEP | harm | lib/s1.ex:1 loses it",
                private: false,
            },
            Find {
                at: "1-1",
                title: "The second order is lost",
                file: "lib/s1.ex:2",
                judged: "KEEP | harm | lib/s1.ex:2 loses it",
                private: false,
            },
        ];
        let kind = ForgeKind::GitHub;
        let plot = Plot {
            finds,
            ..Plot::default()
        };
        let whole = Whole::new(kind, &[("s1", names(kind).app, "")], plot);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        println!("{:#?}", whole.plot.lock().expect("plot").calls);
    }

    fn found(at: &'static str, title: &'static str, file: &'static str) -> Find {
        Find {
            at,
            title,
            file,
            judged: "KEEP | harm | lib/shop.ex:1 loses it",
            private: false,
        }
    }

    #[test]
    fn every_cycle_finds_something() {
        let kind = ForgeKind::GitHub;
        let n = names(kind);
        let plot = Plot {
            finds: vec![
                found("1-1", "Every order is lost", "lib/s1.ex:1"),
                found("2-1", "The order of the library is lost", "lib/s1.ex:2"),
                found("3-1", "The third order is lost on both sides", "lib/s1.ex:2"),
            ],
            fails: vec!["@repairs-2", "@repairs-3"],
            ..Plot::default()
        };
        let whole = Whole::new(kind, &[("s1", n.app, ""), ("s2", n.lib, "s1")], plot);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        println!("{:#?}", whole.plot.lock().expect("plot").calls);
        println!("{:#?}", whole.acts.borrow());
        println!("{:#?}", whole.jobs.borrow());
        panic!("look");
    }
}
