//! The whole-run harness (#9210 rules 1, 2 and 4): a test-only driver that
//! plays the loop driver, the session agent and each owner as a fixed
//! script. It calls `implement-epic` verbs by their command lines and reads
//! only what they print and the files the briefs allow. `loop-start`,
//! `loop-end` and `reviewers` run their verbs' own code with the fake
//! panel's probe and the harness's settings in place of the process's.
//! Each Agent call it plays is recorded with its description and model.
use super::{
    super::{World, block_on, names},
    host_calls::{Caller, Form, HostCall, Operation, cut_off, is_job, of_verb, waits_of},
    panel::FakePanel,
    recorded::Started,
    records::files_named,
    served::{git_runs, run_in},
};
use crate::audit_epic_run_commands::audited::{Audited, audited};
use crate::gitlab_service::with_test_gitlab;
use crate::implement_epic_commands::{
    AdvanceArgs, ImplementEpicCommand, Outcome, ReviewFirstArgs, ReviewPanelArgs, Run, Verb,
    advancing::{Ports, advance_at},
    binding::{Pace, normalize_epic, set_test_checkout},
    bindings::{self, set_test_var, set_test_working_directories},
    cleaning::CLONES,
    debugging::from_debugger,
    dispatch_verb,
    fixing::await_file_paced,
    handles::{expand, shown},
    installation, job_answer,
    ledger::{StartedBy, v2_loop_dir},
    looping::{LoopPlace, Stops, end_loop, record_answer, start_loop},
    programs::set_test_programs,
    recovering::may_act,
    refuse_protocol,
    review_cli::{panel::review_panel_holding, sorting},
    review_first::{
        dispatch::{EFFECTS, Effects},
        review_first_at,
    },
    reviewers::{LOG, append_log},
    steps,
    watching::watch_once,
};
use clap::{Parser, Subcommand as _, parser::ValueSource};
use larch_adapters::forge::GitLabOrigin;
use larch_core::gitlab::{GitLabHost, GitLabProjectPath};
use larch_core::implement_epic::{
    blocks::{self, DurableState},
    cost::cli::USAGE_FILE,
    forge::{AccessTier, ForgeKind},
    inputs::PrInput,
    is_token,
    panel_pins::report_lines,
    settings::Settings,
    table::{FoundRow, StateTable, Step, WaitingRow},
    utc_now,
};
use larch_core::report::{InstructionDeliveries, InstructionUse};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The forge host the fake forges' loops are keyed by.
const HOST: &str = "forge.test";
/// The contract document the briefs name and do not ask to be read whole.
const CONTRACT: &str = "docs/implement-epic.md";
/// The loop driver's Claude Code session.
const DRIVER_SESSION: &str = "0b6fd1c2-aaaa";

/// Rule 4: every wait, poll and watchdog shortened, so a whole run takes
/// seconds and nothing sleeps on wall time beyond these. The probe's and a
/// CLI call's watchdogs are ceilings no call that answers waits out, so they
/// are far past what the fake panel takes on a loaded machine. `AWAIT_SECONDS`
/// is the least the setting allows. Scenario g waits it out on both forges by
/// the clock of its job's fake host, which takes no time.
pub const SHORT_SETTINGS: [(&str, &str); 9] = [
    ("AWAIT_SECONDS", "1"),
    ("AWAIT_POLL", "1"),
    ("WATCH_SECONDS", "1"),
    ("WAKE_SECONDS", "1"),
    ("ROUND_LOCK_SECONDS", "1"),
    ("PROBE_SECONDS", "600"),
    ("CLI_SECONDS", "600"),
    ("GRACE_SECONDS", "0.2"),
    ("APPROVALS_LIFT_SECONDS", "1"),
];

/// One Agent call the harness played.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentCall {
    /// A new agent's id; an Agent call is never a resume.
    pub id: usize,
    pub description: String,
    pub model: String,
}

/// One command line of `implement-epic`.
#[derive(Parser)]
struct Line {
    #[command(subcommand)]
    verb: ImplementEpicCommand,
}

struct NoStops;

impl Stops for NoStops {
    fn watch(&self) -> Result<(), String> {
        Ok(())
    }

    fn stopped(&self) -> bool {
        false
    }
}

/// The plugin root the run's briefs are read from: this checkout.
pub fn plugin_root() -> PathBuf {
    std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).expect("plugin root")
}

thread_local! {
    /// The installation a moved run runs from (#9917); none is this checkout.
    static INSTALLED: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Everything after this runs from the installation at `root` (#9917).
pub fn run_from(root: &Path) {
    set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
    installation::set_test_executable(&root.join("bin/larch"));
    INSTALLED.set(Some(root.to_owned()));
}

fn running_root() -> PathBuf {
    INSTALLED
        .with_borrow(Clone::clone)
        .unwrap_or_else(plugin_root)
}

/// A shipped reference brief's path, `references/<name>`.
pub fn reference(name: &str) -> String {
    running_root()
        .join("skills/implement-epic/references")
        .join(name)
        .display()
        .to_string()
}

/// How often a command is given when the forge loses answers to its writes.
const MOST_REPEATS: usize = 20;

thread_local! {
    /// Whether the forges of this thread's next runs lose the first answer to
    /// each write.
    pub static LOSES_EACH: Cell<bool> = const { Cell::new(false) };
}

/// The words a cut job's unwinding carries: any other panic is a failure.
const CUT: &str = "the job is cut off";

/// A whole run on one fake forge: its world, its panel, and what it called.
pub struct Harness {
    pub world: World,
    pub epic: &'static str,
    pub panel: FakePanel,
    /// `LARCH_IMPLEMENT_EPIC_PROTOCOL`; `None` is unset, and `2` runs as
    /// unset since protocol 1's removal (#9212).
    pub protocol: Option<&'static str>,
    /// `loop-start` runs under `/run-and-debug` (#9915).
    debugged: Cell<bool>,
    pub transcript: PathBuf,
    verbs: RefCell<Vec<String>>,
    agents: RefCell<Vec<AgentCall>>,
    /// Whether [`Self::host_calls`] is kept: only by the cases of
    /// `baseline.rs`, whose verbs `host_calls.rs` sorts.
    counting: Cell<bool>,
    /// Who the script now plays, for [`Self::host_calls`].
    caller: Cell<Caller>,
    /// The script now repairs what was cut off.
    recovering: Cell<bool>,
    /// The verbs now called are a job's own, not its caller's.
    in_job: Cell<bool>,
    /// The next job of `review-first` is cut off after its first call.
    cut_review: Cell<bool>,
    host_calls: RefCell<Vec<HostCall>>,
    /// The session and the owners give their handles (#10050).
    pub by_handle: Cell<bool>,
    /// The handles last given: the session's and an owner's.
    handles: RefCell<[String; 2]>,
    /// What those calls took, with the explicit arguments and by handle.
    pub talk: Cell<[Talk; 2]>,
    /// What the waits for the owner's ended jobs took: `bgjob wait` with the
    /// read of the job's output, where the owner made one, and the `wait` that
    /// answers with it.
    pub waits: Cell<[Talk; 2]>,
    /// The command larch named last as the owner's next, by its words.
    pub next_call: RefCell<Vec<String>>,
    /// Each filled brief of an agent not started yet, by its description.
    briefs: RefCell<BTreeMap<String, PathBuf>>,
    deliveries: RefCell<InstructionDeliveries>,
    /// Each reviewer's clone of a step's newest review, by step and CLI.
    review_clones: RefCell<BTreeMap<(String, String), String>>,
    runs: RefCell<Vec<PathBuf>>,
    synced: RefCell<Option<Synced>>,
    priced: RefCell<BTreeMap<PathBuf, String>>,
}

/// A run's state, waiting and found tables as its last checkpoint or sync
/// wrote them into the epic.
pub type Synced = (StateTable, Vec<WaitingRow>, Vec<FoundRow>);

/// Calls and the characters typed in them and answered to them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Talk {
    pub calls: usize,
    pub typed: usize,
    pub answered: usize,
}

fn owned(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// The characters of `words`, each with the blank or line's end after it.
fn size(words: &[String]) -> usize {
    words.iter().map(|word| word.chars().count() + 1).sum()
}

/// The result file of `job`, which exited with `code`.
fn job_result(job: &str, code: u8) -> String {
    format!("BGJOB_RC={code}\nBGJOB_ELAPSED_S=7\nSTEP={job}\n")
}

/// The job the owner's brief has it run the verb line `words` as, up to its
/// `<k>`.
fn job_name(words: &[&str]) -> String {
    let value = |name: &str| {
        let at = words.iter().position(|word| *word == name);
        words[at.unwrap_or_else(|| panic!("{words:?}")) + 1]
    };
    match words[0] {
        verb @ ("clone" | "clean") => verb.to_owned(),
        "ci-wait" => "green".to_owned(),
        "land" => "landing".to_owned(),
        "review-panel" => format!("cli-{}-{}-panel-1", value("--role"), value("--round")),
        verb => panic!("`{verb}` has no job name in harness.rs"),
    }
}

/// The call `typed` with what its handle stands for in the handle's place.
fn expanded(typed: &[String]) -> Vec<String> {
    expand(typed.iter().map(Into::into).collect())
        .unwrap_or_else(|error| panic!("{typed:?}: {error}"))
        .into_iter()
        .map(|word| word.into_string().expect("text"))
        .collect()
}

/// Each argument given in the command line `words`, by its verb and name, and
/// its values as they were grouped.
fn given_values(words: &[String]) -> Vec<(String, Vec<Vec<std::ffi::OsString>>)> {
    let mut command =
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"));
    let mut matches = command
        .clone()
        .try_get_matches_from(std::iter::once("implement-epic").chain(words.iter().map(|w| &**w)))
        .unwrap_or_else(|error| panic!("{words:?}: {error}"));
    let mut given = Vec::new();
    while let Some((verb, of_verb)) = matches.remove_subcommand() {
        command = command.find_subcommand(&verb).expect("the verb").clone();
        for argument in command.get_arguments() {
            let id = argument.get_id().as_str();
            if of_verb.value_source(id) == Some(ValueSource::CommandLine) {
                let values = of_verb.get_raw_occurrences(id).map_or_default(|times| {
                    times
                        .map(|values| values.map(ToOwned::to_owned).collect())
                        .collect()
                });
                given.push((format!("{verb} {id}"), values));
            }
        }
        matches = of_verb;
    }
    given
}

/// `said` is `wanted`. Where the forge loses answers, a verb was called
/// more than once, and its last call may say that an earlier one did it.
pub fn says(said: &[String], wanted: &[String]) {
    if !LOSES_EACH.get() {
        assert_eq!(said, wanted);
    }
}

impl Harness {
    /// The call `argv` by its caller's handle: its explicit arguments, from
    /// [`expand`] as `larch` itself gets them, and the words the agent types.
    /// `None` for a call that names no run or stays explicit. A command larch
    /// printed has its handle already; in any other the handle and the paths
    /// of the run take the place of what `argv` spells out, and what they
    /// stand for is compared with it.
    fn handed(&self, argv: &[&str]) -> Option<(Vec<String>, Vec<String>)> {
        let owner = matches!(self.caller.get(), Caller::Owner);
        let [session, own] = self.handles.borrow().clone();
        let handle = if owner { own } else { session };
        if !self.by_handle.get() || self.in_job.get() || handle.is_empty() {
            return None;
        }
        let steps = format!("{}/steps/", self.runs.borrow().last()?.display());
        if argv.contains(&"--handle") {
            let typed = owned(argv);
            return Some((expanded(&typed), typed));
        }
        // `checks` and `approvals` take it after their own verb.
        let at = 1 + usize::from(matches!(argv[0], "checks" | "approvals"));
        let mut typed = owned(&argv[..at]);
        let mut left_out = false;
        let mut words = argv[at..].iter();
        while let Some(word) = words.next() {
            if *word == "--run" || (owner && matches!(*word, "--step" | "--dir")) {
                words.next();
                left_out = true;
            } else if word.starts_with(&steps) && !word.contains("/clones/") {
                typed.push(format!("steps/{}", &word[steps.len()..]));
            } else {
                typed.push((*word).to_owned());
            }
        }
        if !left_out {
            return None;
        }
        typed.splice(at..at, ["--handle".to_owned(), handle]);
        let line = expanded(&typed);
        // A path larch printed is relative, and `argv` gives it back so.
        let meant: Vec<String> = argv
            .iter()
            .map(|word| {
                word.strip_prefix("steps/")
                    .map_or_else(|| (*word).to_owned(), |path| format!("{steps}{path}"))
            })
            .collect();
        assert_eq!(given_values(&line), given_values(&meant), "{typed:?}");
        Some((line, typed))
    }

    /// What the wait for the ended `job` takes its owner in `step`: before,
    /// `bgjob wait`'s lines and then, where its brief had it `read` them, the
    /// job's output, and after, `wait`'s answer. The job's files are the
    /// harness's own, so the run holds nothing of it.
    fn measure_wait(&self, job: &str, step: &str, done: &Outcome, read: bool) {
        if !self.by_handle.get() || !matches!(self.caller.get(), Caller::Owner) {
            return;
        }
        let run = self.runs.borrow().last().expect("a run").clone();
        let handle = self.handles.borrow()[1].clone();
        let dir = self.waits_dir(step);
        let output = done.lines.join("\n") + "\n";
        let jobs = dir.join("bgjob");
        std::fs::create_dir_all(&jobs).expect("bgjob");
        std::fs::write(
            jobs.join(format!("{job}.result.env")),
            job_result(job, done.code),
        )
        .expect("result");
        std::fs::write(jobs.join(format!("{job}.stdout.log")), &output).expect("output");
        let waited: Vec<std::ffi::OsString> = [
            "--step",
            job,
            "--tmpdir",
            &dir.display().to_string(),
            "--max-wait-s",
            "1",
        ]
        .map(Into::into)
        .into();
        let (said, code) = crate::bgjob_commands::wait_output_at(
            &bindings::process_host,
            &waited,
            Some(&bindings::bgjob_registry_root()),
        );
        assert!(said.starts_with("BGJOB_STATUS=DONE\n"), "{said}");
        let answer = job_answer::answer(&dir, job, (&said, code));
        let run = run.display().to_string();
        let log = format!("{run}/steps/{step}/bgjob/{job}.stdout.log");
        let [mut old, mut new] = self.waits.get();
        old.calls += 1;
        old.typed += size(&owned(&[
            "wait", "--run", &run, "--step", step, "--job", job,
        ]));
        old.answered += said.chars().count();
        if read {
            old.calls += 1;
            old.typed += size(&owned(&["cat", &log]));
            old.answered += output.chars().count();
        }
        new.calls += 1;
        new.typed += size(&owned(&["wait", "--handle", &handle, "--job", job]));
        let shown: Vec<String> = answer.lines.iter().map(|line| shown(line)).collect();
        new.answered += size(&shown);
        self.waits.set([old, new]);
    }

    /// Where [`Self::measure_wait`] keeps the files of `step`'s jobs.
    fn waits_dir(&self, step: &str) -> PathBuf {
        self.world.scratch().join("waits").join(step)
    }

    /// Count the call `argv`, typed by handle as `typed`, and its answer
    /// `lines`, by handle `short`.
    fn count_talk(&self, argv: &[String], typed: &[String], lines: &[String], short: &[String]) {
        let mut talk = self.talk.get();
        let sizes = [(size(argv), size(lines)), (size(typed), size(short))];
        for (talk, (typed, answered)) in talk.iter_mut().zip(sizes) {
            talk.calls += 1;
            talk.typed += typed;
            talk.answered += answered;
        }
        self.talk.set(talk);
    }

    /// A protocol-2 run of an open epic with no description yet, the
    /// protocol setting unset (#9211), the fake panel logged in, and every
    /// setting of rule 4 shortened.
    pub fn new(kind: ForgeKind) -> Self {
        let epic = names(kind).epic;
        let world = World::new(kind, epic);
        // The run's account wrote every issue, so a reformat block needs it
        // to have write access.
        for project in [names(kind).app, names(kind).lib] {
            world.forge.set_tier(project, "run-bot", AccessTier::Write);
        }
        world.forge.add_issue(epic, "[EPIC] Ship it", "Plan.\n");
        world.forge.state().loses_each = LOSES_EACH.get();
        let panel = FakePanel::new(&world.scratch().join("panel"));
        set_test_var("PATH", &panel.path());
        run_in(world.scratch());
        set_test_programs(Arc::new(Started {
            scratch: world.scratch().to_owned(),
            panel: panel.programs(),
        }));
        // No process of a scenario works in a clone. The tests of the cleaning
        // have ones that do, and ask the kernel (#10146).
        set_test_working_directories(Some(Vec::new()));
        for (name, value) in SHORT_SETTINGS {
            set_test_var(&format!("LARCH_IMPLEMENT_EPIC_{name}"), value);
        }
        // A job left running that ignores TERM is killed after this grace.
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        let transcript = world.claude_session(DRIVER_SESSION);
        Self {
            world,
            epic,
            panel,
            protocol: None,
            debugged: Cell::new(false),
            transcript,
            verbs: RefCell::new(Vec::new()),
            agents: RefCell::new(Vec::new()),
            counting: Cell::new(false),
            caller: Cell::new(Caller::Driver),
            recovering: Cell::new(false),
            in_job: Cell::new(false),
            cut_review: Cell::new(false),
            host_calls: RefCell::new(Vec::new()),
            by_handle: Cell::new(false),
            handles: RefCell::default(),
            talk: Cell::default(),
            waits: Cell::default(),
            next_call: RefCell::default(),
            briefs: RefCell::new(BTreeMap::new()),
            deliveries: RefCell::new(InstructionDeliveries::default()),
            review_clones: RefCell::new(BTreeMap::new()),
            runs: RefCell::new(Vec::new()),
            synced: RefCell::new(None),
            priced: RefCell::new(BTreeMap::new()),
        }
    }

    /// Put a protocol-2 state block of `steps` into the epic's description.
    pub fn plan(&self, steps: Vec<Step>) {
        self.plan_under("Plan.\n", steps);
    }

    /// [`Self::plan`] under the epic's own `text`.
    pub fn plan_under(&self, text: &str, steps: Vec<Step>) {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        let state = DurableState {
            table,
            ..DurableState::default()
        };
        let body = blocks::write_block(text, "state", Some(&blocks::render_state_for(&state, 2)))
            .expect("state block");
        self.world
            .forge
            .state()
            .issues
            .get_mut(self.epic)
            .expect("epic")
            .body = body;
    }

    /// A child issue `<project>#<number>` of the epic.
    pub fn child(&self, project: &str, number: u32) -> String {
        let issue = format!("{project}#{number}");
        self.world
            .forge
            .add_issue(&issue, &format!("Leaf {number}"), "A leaf.\n");
        self.world
            .forge
            .state()
            .issues
            .get_mut(&issue)
            .expect("child")
            .parent = Some(self.epic.to_owned());
        issue
    }

    /// Session `n` as the loop driver starts it and its brief begins it:
    /// the Agent call `session <n>`, then `start-run` with the brief's
    /// inputs. The run directory and the filled brief.
    pub fn start_session(&self, n: u32) -> (String, String) {
        let (run, brief, _) = self.start_session_lines(n);
        (run, brief)
    }

    /// [`Self::start_session`], and every line `start-run` printed.
    pub fn start_session_lines(&self, n: u32) -> (String, String, Vec<String>) {
        self.agent(&format!("session {n}"), "opus");
        let brief = std::fs::read_to_string(self.loop_dir().join(format!("session-{n}-brief.md")))
            .expect("session brief");
        self.deliver("session", "session.md", &brief);
        let brief = super::super::expanded(&brief);
        self.acting(Caller::Session);
        let (scratch, id) = (input(&brief, "Scratch"), input(&brief, "Session id"));
        let (dir, transcript) = (
            input(&brief, "Loop directory"),
            input(&brief, "Loop driver's transcript"),
        );
        let session = n.to_string();
        let mut argv = vec![
            "start-run",
            "--scratch",
            &scratch,
            "--epic",
            self.epic,
            "--session",
            &session,
            "--protocol",
            "2",
            "--session-id",
            &id,
            "--loop",
            &dir,
        ];
        if transcript != "-" {
            argv.extend(["--transcript", &transcript]);
        }
        let limit = input(&brief, "Limit");
        if limit != "none" {
            argv.extend(["--limit", &limit]);
        }
        let started = self.ok(&argv);
        let run = started[0]
            .strip_prefix("run ")
            .expect("run line")
            .to_owned();
        self.runs.borrow_mut().push(PathBuf::from(&run));
        if let Some(handle) = started.iter().find_map(|line| line.strip_prefix("handle ")) {
            handle.clone_into(&mut self.handles.borrow_mut()[0]);
        }
        (run, brief, started)
    }

    /// The loops' scratch directory.
    pub fn scratch(&self) -> PathBuf {
        self.world.scratch().join("s")
    }

    /// The protocol-2 loop directory of the epic.
    pub fn loop_dir(&self) -> PathBuf {
        v2_loop_dir(&self.scratch(), HOST, self.epic)
    }

    fn record(&self, verb: &str) {
        self.record_as(verb, verb);
    }

    /// [`Self::record`], the host call named `call`.
    fn record_as(&self, verb: &str, call: &str) {
        self.verbs.borrow_mut().push(verb.to_owned());
        if self.counting.get() {
            self.count(of_verb(self.caller.get(), call));
        }
    }

    /// Count the brief behind each of the panel's `reads`, made by the
    /// review verb `argv`: a reviewer asked twice got its brief twice. The
    /// judge's is its brief as `sort-findings` writes it, for one PR of fixed
    /// commits and without the findings it sorts.
    fn deliver_to_panel(&self, argv: &[&str], reads: &[String]) {
        for read in reads {
            // `review-<role>-<round>-<cli>-<attempt>-call<n>`.
            let name = read.rsplit('/').next().expect("a staging directory");
            let words: Vec<&str> = name.split('-').collect();
            let (role, cli) = (words[1], words[words.len() - 3]);
            if role == "sort" {
                let pr = PrInput {
                    base: "0".repeat(40),
                    head: "1".repeat(40),
                    ..PrInput::default()
                };
                self.deliver("sort", "sort.md", &sorting::brief("", &[pr]));
                continue;
            }
            let brief = argv
                .windows(3)
                .find(|args| args[0] == "--call" && args[1].starts_with(cli))
                .map(|args| args[2])
                .or_else(|| {
                    argv.windows(2)
                        .find(|args| args[0] == "--brief")
                        .map(|args| args[1])
                })
                .expect("the reviewer's brief");
            let text = std::fs::read_to_string(brief).expect("the reviewer's brief");
            self.deliver(role, &format!("{cli}'s brief"), &text);
        }
    }

    /// Keep [`Self::host_calls`] from here on.
    pub fn count_host_calls(&self) {
        self.counting.set(true);
    }

    /// The script goes on as `caller`.
    pub fn acting(&self, caller: Caller) {
        self.caller.set(caller);
    }

    /// Whether what follows is done only because something was cut off.
    pub fn recovering(&self, on: bool) {
        self.recovering.set(on);
    }

    /// `work` as the inside of a job: none of its verbs is a host call.
    pub fn in_job<T>(&self, work: impl FnOnce() -> T) -> T {
        self.in_job.set(true);
        let done = work();
        self.in_job.set(false);
        done
    }

    /// Count `calls` as the script's caller made them.
    pub fn count(&self, calls: impl IntoIterator<Item = HostCall>) {
        if !self.counting.get() || self.in_job.get() {
            return;
        }
        let recovering = self.recovering.get();
        self.host_calls
            .borrow_mut()
            .extend(calls.into_iter().map(|mut call| {
                if recovering {
                    call.operation = Operation::Recovery;
                }
                call
            }));
    }

    /// The caller launched `job`, which was cut off after `waits` waits.
    pub fn launched(&self, job: &str, waits: usize) {
        self.count(cut_off(self.caller.get(), job, waits));
    }

    /// The caller waited for the job that `verb` started, `most` times at most.
    pub fn waited(&self, verb: &str, most: usize) {
        self.count(waits_of(self.caller.get(), verb, most));
    }

    /// Cut the next job of `review-first` off after its first reviewer's
    /// call, as a killed process leaves it.
    pub fn cut_next_review(&self) {
        self.cut_review.set(true);
    }

    /// `review-first`, whose job runs here by its own command line and leaves
    /// the files that a job leaves.
    fn review_first(&self, args: &ReviewFirstArgs) -> Verb {
        self.with_effects(&args.step, |effects, root| {
            review_first_at(args, Some(root), effects)
        })
    }

    /// `advance`, its review as [`Self::review_first`] runs it.
    fn advance(&self, args: &AdvanceArgs) -> Verb {
        self.with_effects(&args.step, |effects, root| {
            let ports = Ports {
                root: Some(root),
                effects,
                acting: &may_act,
            };
            advance_at(args, &ports)
        })
    }

    /// `run` with the effects of a first review of `step` and the plugin's root.
    fn with_effects(&self, step: &str, run: impl FnOnce(&Effects<'_>, &str) -> Verb) -> Verb {
        let start = |dir: &Path, name: &str, words: &[String], _: u32| {
            let words: Vec<&str> = words[2..].iter().map(String::as_str).collect();
            let jobs = dir.join("bgjob");
            let write = |end: &str, text: String| {
                std::fs::write(jobs.join(format!("{name}.{end}")), text).expect("job file");
            };
            std::fs::create_dir_all(&jobs).expect("bgjob");
            write("stdout.log", String::new());
            let job = AssertUnwindSafe(|| self.in_job(|| self.run(&words)));
            match catch_unwind(job) {
                Ok(done) => {
                    let done = done?;
                    write("stdout.log", done.lines.join("\n") + "\n");
                    write("result.env", job_result(name, done.code));
                    // Its brief forbids the read of this job's files.
                    self.measure_wait(name, step, &done, false);
                }
                Err(cut) if cut.downcast_ref::<&str>() == Some(&CUT) => self.in_job.set(false),
                Err(failure) => resume_unwind(failure),
            }
            Ok(format!("BGJOB_STATUS=STARTED\nBGJOB_STEP={name}\n"))
        };
        let panel = |args: &ReviewPanelArgs, held: &[String]| self.job_panel(args, held);
        let effects = Effects {
            start: &start,
            panel: &panel,
            ..EFFECTS
        };
        let root = running_root().display().to_string();
        run(&effects, &root)
    }

    /// The panel of `review-first`'s job, or, cut off, its first call alone.
    fn job_panel(&self, args: &ReviewPanelArgs, held: &[String]) -> Verb {
        let round = args.round.to_string();
        if self.cut_review.replace(false) {
            let run = args.run.display().to_string();
            self.ok(&[
                "review-cli",
                "--run",
                &run,
                "--step",
                &args.step,
                "--cli",
                &args.call[0],
                "--role",
                "review",
                "--round",
                &round,
                "--attempt",
                "1",
                "--brief",
                &args.call[1],
                "--clone",
                &args.call[2],
                "--prs",
                &args.prs,
                "--post",
                &args.prs,
            ]);
            // No panic message: nothing went wrong.
            resume_unwind(Box::new(CUT));
        }
        let before = self.panel.reads().len();
        let done = review_panel_holding(args, held);
        let mut calls = Vec::new();
        for call in args.call.chunks(3) {
            calls.push("--call");
            calls.extend(call.iter().map(String::as_str));
        }
        self.deliver_to_panel(&calls, &self.panel.reads()[before..]);
        done
    }

    /// The caller sent `what` to an agent under way (`SendMessage`).
    pub fn message(&self, what: &str) {
        self.count([HostCall {
            caller: self.caller.get(),
            operation: Operation::Dispatch,
            form: Form::Message,
            what: what.to_owned(),
        }]);
    }

    /// The clone `cli` reviewed `step` in, kept for its checks.
    pub fn keep_review_clone(&self, step: &str, cli: &str, clone: &str) {
        self.review_clones
            .borrow_mut()
            .insert((step.to_owned(), cli.to_owned()), clone.to_owned());
    }

    /// The clone [`Self::keep_review_clone`] kept last.
    pub fn review_clone(&self, step: &str, cli: &str) -> String {
        self.review_clones.borrow()[&(step.to_owned(), cli.to_owned())].clone()
    }

    /// The caller wrote the round file or hand-back `name` itself.
    pub fn wrote(&self, name: &str) {
        self.count([HostCall {
            caller: self.caller.get(),
            operation: Operation::Recording,
            form: Form::File,
            what: name.to_owned(),
        }]);
    }

    /// Every host call, in order.
    pub fn host_calls(&self) -> Vec<HostCall> {
        self.host_calls.borrow().clone()
    }

    /// An agent or reviewer in `role` got `text`, filled from `source`.
    pub fn deliver(&self, role: &str, source: &str, text: &str) {
        self.deliveries
            .borrow_mut()
            .count(role, InstructionUse::Delivered, source, text);
    }

    /// The instructions given so far.
    pub fn deliveries(&self) -> InstructionDeliveries {
        self.deliveries.borrow().clone()
    }

    /// Every session's run directory, in the order they started.
    pub fn runs(&self) -> Vec<PathBuf> {
        self.runs.borrow().clone()
    }

    /// The tables the last checkpoint or sync wrote into the epic, as its
    /// run held them; `None` before any.
    pub fn synced(&self) -> Option<Synced> {
        self.synced.borrow().clone()
    }

    /// Each panel usage file as the last checkpoint that priced it read it,
    /// by its path.
    pub fn priced(&self) -> BTreeMap<PathBuf, String> {
        self.priced.borrow().clone()
    }

    /// Every verb called, in order.
    pub fn verbs(&self) -> Vec<String> {
        self.verbs.borrow().clone()
    }

    /// How much this run did: the verbs it called, the calls the fake
    /// panel's programs got and this thread's git runs, the harness having a
    /// thread of its own. It counts work, not seconds, so it is the same on
    /// a loaded machine.
    pub fn work(&self) -> usize {
        self.verbs.borrow().len() + self.panel.calls().len() + git_runs()
    }

    /// One verb as its command line, refused or not. By handle, the caller
    /// types the short call, what runs is what the handle stands for, and the
    /// caller gets what `larch` shows.
    pub fn run(&self, argv: &[&str]) -> Result<Outcome, String> {
        let Some((line, typed)) = self.handed(argv) else {
            return self.run_line(argv);
        };
        let words: Vec<&str> = line.iter().map(String::as_str).collect();
        let mut outcome = self.run_line(&words).map_err(|error| shown(&error))?;
        if matches!(self.caller.get(), Caller::Owner)
            && words[0] != "review-first"
            && is_job(words[0])
            && let Some(at) = words.iter().position(|word| *word == "--step")
        {
            let (step, name) = (words[at + 1], job_name(&words));
            let jobs = self.waits_dir(step).join("bgjob");
            let job = (1..100)
                .map(|k| format!("{name}-{k}"))
                .find(|job| !jobs.join(format!("{job}.result.env")).exists())
                .expect("a free number");
            self.measure_wait(&job, step, &outcome, true);
        }
        let short: Vec<String> = outcome.lines.iter().map(|line| shown(line)).collect();
        // A wait is measured with the read it replaces, by `measure_wait`.
        if words[0] != "wait" {
            self.count_talk(&line, &typed, &outcome.lines, &short);
        }
        outcome.lines = short;
        Ok(outcome)
    }

    /// One verb by its explicit arguments. A forge that loses the first answer
    /// to each write (`loses_each`) has the caller of a verb that did not end
    /// well give the same command again, as an agent does.
    fn run_line(&self, argv: &[&str]) -> Result<Outcome, String> {
        let forge = &self.world.forge;
        for _ in 0..MOST_REPEATS {
            let before = forge.state().lost_calls.len();
            let outcome = self.run_once(argv);
            let ended_well = matches!(&outcome, Ok(outcome) if outcome.code == 0);
            if ended_well || forge.state().lost_calls.len() == before {
                return outcome;
            }
        }
        panic!("{argv:?} still loses an answer after {MOST_REPEATS} calls");
    }

    /// One verb, run once.
    fn run_once(&self, argv: &[&str]) -> Result<Outcome, String> {
        assert!(
            !matches!(
                argv.first(),
                Some(&("loop-start" | "loop-end" | "reviewers"))
            ),
            "{argv:?} runs through its own method"
        );
        let line =
            Line::try_parse_from(std::iter::once("implement-epic").chain(argv.iter().copied()))
                .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        if argv[0] == "checks" {
            self.record_as("checks", &argv[..2].join(" "));
        } else if argv[0] == "wait" {
            // Its job's schedule counts each wait ([`Self::waited`]).
            self.verbs.borrow_mut().push(argv[0].to_owned());
        } else {
            self.record(argv[0]);
        }
        let read = self.panel.reads().len();
        refuse_protocol(&line.verb)?;
        if INSTALLED.with_borrow(Option::is_some)
            && let Some(root) = installation::admit_verb(&line.verb)?
        {
            return Err(installation::hand_over(&root));
        }
        let outcome = match line.verb {
            ImplementEpicCommand::Brief(brief) => {
                steps::brief_at(&brief, Some(&running_root().display().to_string()))
            }
            // The verb reads no environment under test: rule 4's settings,
            // on a clock that never sleeps.
            ImplementEpicCommand::AwaitFile(wait) => {
                Settings::from_lookup(bindings::env).and_then(|settings| {
                    block_on(await_file_paced(&wait, &Pace::fake(0), &settings, || {}))
                })
            }
            ImplementEpicCommand::ReviewFirst(first) => self.review_first(&first),
            ImplementEpicCommand::Advance(advance) => self.advance(&advance),
            verb => dispatch_verb(verb),
        };
        if matches!(argv[0], "review-cli" | "review-panel") {
            self.deliver_to_panel(argv, &self.panel.reads()[read..]);
        }
        if argv[0] == "brief"
            && let Ok(outcome) = &outcome
            && let [path, description, ..] = outcome.lines.as_slice()
            && let (Some(path), Some(description)) = (
                path.strip_prefix("brief "),
                description.strip_prefix("description "),
            )
        {
            let text = std::fs::read_to_string(path).expect("brief");
            if let Some((_, rest)) = text.split_once("Your handle is `") {
                let handle = rest.split('`').next().unwrap_or_default();
                handle.clone_into(&mut self.handles.borrow_mut()[1]);
            }
            self.briefs
                .borrow_mut()
                .insert(description.to_owned(), PathBuf::from(path));
        }
        if matches!(argv[0], "checkpoint" | "sync")
            && matches!(&outcome, Ok(outcome) if outcome.code == 0)
        {
            let run = argv
                .iter()
                .position(|arg| *arg == "--run")
                .and_then(|index| argv.get(index + 1))
                .expect("--run");
            if argv[0] == "checkpoint" {
                let mut priced = self.priced.borrow_mut();
                for path in files_named(Path::new(run), USAGE_FILE) {
                    let text = std::fs::read_to_string(&path).expect("usage file");
                    priced.insert(path, text);
                }
            }
            let run = Run::open(Path::new(run)).expect("run");
            *self.synced.borrow_mut() = Some((
                run.table().expect("table"),
                run.waiting().expect("waiting"),
                run.found().expect("found"),
            ));
        }
        outcome
    }

    /// [`Self::run`], which must exit 0: its lines.
    pub fn ok(&self, argv: &[&str]) -> Vec<String> {
        let outcome = self
            .run(argv)
            .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        assert_eq!(outcome.code, 0, "{argv:?}: {:?}", outcome.lines);
        outcome.lines
    }

    /// The loop's settings: the protocol of rule 1, this process as the
    /// loop's, and every other setting from the run's test environment.
    fn lookup(&self, name: &str) -> Option<String> {
        match name {
            "LARCH_IMPLEMENT_EPIC_PROTOCOL" => self.protocol.map(str::to_owned),
            "LARCH_IMPLEMENT_EPIC_LOOP_PID" => Some(std::process::id().to_string()),
            _ => bindings::env(name),
        }
    }

    /// `loop-start`, with `--limit` when `limit` is given, run as the verb
    /// runs with the fake panel's probe.
    pub fn loop_start(&self, limit: Option<&str>) -> Result<Vec<String>, String> {
        self.start_loop_as(self.epic, limit)
    }

    /// `loop-start --parent-context context` (#9915).
    pub fn loop_start_under(&self, context: &Path) -> Result<Vec<String>, String> {
        self.debugged.set(from_debugger(Some(context))?);
        self.loop_start(None)
    }

    /// Rule 9: `loop-start` given the epic by its bare number, resolved
    /// through the checkout's `[larch-epics]` table: `epic_repo` on GitHub,
    /// `epic_group_url` on GitLab.
    pub fn loop_start_bare(&self, kind: ForgeKind) -> Result<Vec<String>, String> {
        let (home, number) = match kind {
            ForgeKind::GitHub => self.epic.split_once('#'),
            ForgeKind::GitLab => self.epic.split_once('&'),
        }
        .expect("the epic's home and number");
        let checkout = self.world.scratch().join("checkout");
        std::fs::create_dir_all(&checkout).expect("checkout");
        let table = match kind {
            ForgeKind::GitHub => format!("epic_repo = \"{home}\""),
            ForgeKind::GitLab => format!("epic_group_url = \"https://{HOST}/{home}\""),
        };
        std::fs::write(
            checkout.join("tools-config.toml"),
            format!("[larch-epics]\n{table}\n"),
        )
        .expect("config");
        set_test_checkout(Some((checkout, Some("o/elsewhere".to_owned()))));
        let started = match kind {
            ForgeKind::GitHub => self.start_loop_as(number, None),
            ForgeKind::GitLab => {
                let origin = GitLabOrigin {
                    host: GitLabHost::parse(HOST).expect("host"),
                    project: GitLabProjectPath::parse("o/elsewhere").expect("project"),
                };
                with_test_gitlab(origin, "https://127.0.0.1:9", || {
                    self.start_loop_as(number, None)
                })
            }
        };
        set_test_checkout(None);
        started
    }

    /// `loop-start` on the epic argument `epic`, normalized as the verb
    /// normalizes it.
    fn start_loop_as(&self, epic: &str, limit: Option<&str>) -> Result<Vec<String>, String> {
        self.record("loop-start");
        let epic = &normalize_epic(epic)?;
        let scratch = self.scratch();
        let root = running_root();
        start_loop(
            &LoopPlace {
                scratch: &scratch,
                epic,
                root: &root,
                workdir: &scratch,
                limit,
                asap: false,
                started_by: StartedBy::Loop,
                debugged: self.debugged.get(),
            },
            None,
            &|| Ok(self.transcript.clone()),
            &|name| self.lookup(name),
            &Pace::fake(0),
            &NoStops,
            &|| self.panel.probe(),
        )
    }

    /// The operator types `words` in the loop driver's session, whose
    /// transcript the verbs of this thread then read.
    pub fn operator_types(&self, words: &str) {
        self.driver_entry(&serde_json::json!({
            "type": "user",
            "uuid": format!("typed {words}"),
            "origin": {"kind": "human"},
            "message": {"content": words},
        }));
    }

    /// The loop driver puts `asked` with `AskUserQuestion`, and the operator
    /// answers `answer`.
    pub fn operator_answers(&self, asked: &str, answer: &str) {
        self.driver_entry(&serde_json::json!({
            "type": "assistant",
            "uuid": format!("ask {asked}"),
            "message": {"content": [
                {"type": "tool_use", "id": asked, "name": "AskUserQuestion"},
            ]},
        }));
        self.driver_entry(&serde_json::json!({
            "type": "user",
            "uuid": format!("answer {asked}"),
            "message": {"content": [{"type": "tool_result", "tool_use_id": asked}]},
            "toolUseResult": {"answers": {asked: answer}},
        }));
    }

    /// Add `entry` to the loop driver's transcript, the host's own.
    fn driver_entry(&self, entry: &serde_json::Value) {
        use std::io::Write as _;
        set_test_var("CLAUDE_CODE_SESSION_ID", DRIVER_SESSION);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.transcript)
            .expect("transcript");
        writeln!(file, "{entry}").expect("entry");
    }

    /// `loop-answer` on the loop directory `dir`.
    pub fn loop_answer_at(
        &self,
        dir: &Path,
        reference: &str,
        answer: &str,
    ) -> Result<Vec<String>, String> {
        self.record("loop-answer");
        record_answer(dir, reference, answer, None, &Pace::fake(0))
    }

    /// `loop-end`.
    pub fn loop_end(&self) -> Result<Vec<String>, String> {
        self.loop_end_at(&self.loop_dir())
    }

    /// `loop-end` on the loop directory `dir` (a version-58 loop's).
    pub fn loop_end_at(&self, dir: &Path) -> Result<Vec<String>, String> {
        self.record("loop-end");
        end_loop(dir, &|name| self.lookup(name), &Pace::fake(0))
    }

    /// `reviewers --run <run>`, run as the verb runs with the fake panel's
    /// probe: its lines, logged in the run's reviewer log.
    pub fn reviewers(&self, run: &Path) -> Vec<String> {
        self.record("reviewers");
        let lines = report_lines(&self.panel.probe().expect("probe"));
        append_log(&run.join(LOG), &utc_now(), &lines).expect("reviewer log");
        lines
    }

    /// `watch --run <run>` on a clock `ahead` seconds past now, so an
    /// owner's deadline passes with no sleep: what it printed, and its exit.
    pub fn watch_ahead(&self, run: &Path, ahead: i64) -> Outcome {
        self.record("watch");
        let run = Run::open(run).expect("run");
        let settings = Settings::from_lookup(bindings::env).expect("settings");
        let clock = Pace::fake(Pace::real().now() + ahead);
        block_on(watch_once(&run, &clock, &settings, None, false)).expect("watch")
    }

    /// One Agent call: a new agent, its description and model recorded.
    pub fn agent(&self, description: &str, model: &str) -> usize {
        self.count([HostCall {
            caller: self.caller.get(),
            operation: Operation::Dispatch,
            form: Form::Launch,
            what: "agent".to_owned(),
        }]);
        if let Some(path) = self.briefs.borrow_mut().remove(description) {
            let text = std::fs::read_to_string(path).expect("the agent's brief");
            let role = description.split(' ').nth(1).unwrap_or(description);
            self.deliver(role, &format!("{role}'s brief"), &text);
            if text.contains(CONTRACT) {
                self.deliveries
                    .borrow_mut()
                    .count(role, InstructionUse::Named, CONTRACT, "");
            }
        }
        let mut agents = self.agents.borrow_mut();
        let id = agents.len() + 1;
        agents.push(AgentCall {
            id,
            description: description.to_owned(),
            model: model.to_owned(),
        });
        id
    }

    /// Every Agent call played, in order.
    pub fn agents(&self) -> Vec<AgentCall> {
        self.agents.borrow().clone()
    }

    /// The checks every scenario ends with (rules 2 and 12, and #9329
    /// acceptance 3): each Agent call's description in the grammar, each a
    /// new agent (the harness has no `TaskStop` to play), the epic read by
    /// `audit-epic-run read` with no fault and read back as a fresh
    /// session reads it, and no build output outside the step clones.
    pub fn finish(&self) -> Audited {
        let agents = self.agents();
        for (index, call) in agents.iter().enumerate() {
            assert!(
                description_ok(&call.description),
                "Agent description `{}` is outside the grammar",
                call.description
            );
            assert_eq!(
                call.id,
                index + 1,
                "an Agent call resumed agent {}",
                call.id
            );
        }
        // Rule 12: the audit reads the epic with no fault.
        let audit = audited(
            &self.world.forge,
            self.epic,
            &self.world.scratch().join("audit"),
        )
        .expect("audit-epic-run read");
        for line in ["ignored 0", "faults 0"] {
            assert!(
                audit.lines.contains(&line.to_owned()),
                "{:?}\n{}",
                audit.lines,
                audit.file("faults.tsv")
            );
        }
        super::records::read_back(self);
        let outside = builds_outside_clones(self.world.scratch());
        assert!(
            outside.is_empty(),
            "build output outside the step clones: {outside:?}"
        );
        audit
    }
}

/// The value after `<label>: ` on a filled session brief's input lines, up
/// to the next `. ` or the line's end.
pub fn input(brief: &str, label: &str) -> String {
    let start = brief
        .find(&format!("{label}: "))
        .unwrap_or_else(|| panic!("the brief has no `{label}` input"))
        + label.len()
        + 2;
    let line = brief[start..].lines().next().unwrap_or_default();
    line.find(". ")
        .map_or_else(
            || line.strip_suffix('.').unwrap_or(line),
            |end| &line[..end],
        )
        .to_owned()
}

/// Whether `text` is a role's name: lower-case letters and digits.
fn word(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) && !text.starts_with('0')
}

/// Rule 2's grammar of an Agent call's description: `session <n>`,
/// `<step> own[ <k>]`, `<step> fix <n>`, `<step> skill[ 2]`, or
/// `<qref> <role>[ <k>]`.
pub fn description_ok(description: &str) -> bool {
    let words: Vec<&str> = description.split(' ').collect();
    let qref = |text: &str| text.strip_prefix('q').is_some_and(number);
    match words.as_slice() {
        ["session", n] => number(n),
        [step, "own" | "skill"] | [step, "skill", "2"] => is_token(step),
        [step, "own" | "fix", k] => is_token(step) && number(k),
        [reference, role] => qref(reference) && word(role),
        [reference, role, k] => qref(reference) && word(role) && number(k),
        _ => false,
    }
}

/// Rust build output (a `target` directory or an `.rlib`) anywhere under
/// `root` but inside a step's clones (`<run>/steps/<step>/clones/`, where
/// `clone` makes them and `clean` deletes them): what #9329 acceptance 3
/// forbids.
pub fn builds_outside_clones(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let step_clones = dir.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new("steps"))
                && name == CLONES;
            if step_clones {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let rlib = Path::new(&name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("rlib"));
            if is_dir && name == "target" || !is_dir && rlib {
                found.push(path);
            } else if is_dir {
                pending.push(path);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{builds_outside_clones, description_ok};
    use std::path::PathBuf;

    #[test]
    fn the_description_grammar_takes_each_form_and_nothing_else() {
        for good in [
            "session 1",
            "9210 own",
            "9210 own 2",
            "e1-p2 own",
            "b9329 fix 1",
            "s1 skill",
            "s1 skill 2",
            "q6 review",
            "q6 review 2",
        ] {
            assert!(description_ok(good), "{good}");
        }
        for bad in [
            "session",
            "session 0",
            "-s1 own",
            "s1 own 0",
            "s1 fix",
            "s1 skill 3",
            "s1 review",
            "q6",
            "s1  own",
            "s1 own 2 more",
        ] {
            assert!(!description_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_build_outside_a_step_clone_is_found() {
        let temp = tempfile::tempdir().expect("tmp"); // lint-tempfile-dir: ok a disposable tree per test
        let root = temp.path();
        let clone = root.join("run/steps/s1/clones/s1-implement-1");
        std::fs::create_dir_all(clone.join("target/debug")).expect("clone build");
        std::fs::write(clone.join("target/debug/liby.rlib"), "").expect("clone rlib");
        std::fs::create_dir_all(root.join("run/steps/s1/notes")).expect("step dir");
        assert_eq!(builds_outside_clones(root), Vec::<PathBuf>::new());
        std::fs::create_dir_all(root.join("run/steps/s1/clone-x/target/debug"))
            .expect("not a clone");
        std::fs::create_dir_all(root.join("run/target/debug")).expect("outside");
        std::fs::write(root.join("run/steps/s1/notes/libx.rlib"), "").expect("rlib");
        let mut found = builds_outside_clones(root);
        found.sort();
        assert_eq!(
            found,
            [
                root.join("run/steps/s1/clone-x/target"),
                root.join("run/steps/s1/notes/libx.rlib"),
                root.join("run/target")
            ]
        );
    }
}
