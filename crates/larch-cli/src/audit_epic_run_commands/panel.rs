//! `audit-epic-run panel`: one reviewer's call, its review (#9237) or its
//! vote in one round, which resumes the review's session (#9239).
//!
//! Every refusal comes before a CLI is called. Then the reviewer is probed,
//! unless it has a session already; the audit's one snapshot of larch's source
//! is taken or read, and the reviewer's own clone of it; and what the reviewer
//! reads is staged under that clone's `.git`. The call goes through
//! `/implement-epic`'s reviewer transport. Its session is kept before its
//! answer is checked, so a retry for a malformed answer resumes it.
//!
//! The command makes no forge call, and each invocation is one attempt: the
//! retry is the skill's.

pub mod alone;
mod snapshot;
#[cfg(test)]
pub use snapshot::tests::snapshot_tests::answer_git;
pub mod sorting;

use crate::implement_epic_commands::{
    Outcome, Verb,
    account::{EpicAccount, owner},
    bindings,
    locks::link_whole,
    real_dir,
    review_cli::{
        Called, Stop, call_environment, required, run_call, stop_signal, transport_reason,
        vendor_handle,
    },
    reviewers::{probe, read_pins},
    write_atomic,
};
use clap::Args;
use larch_adapters::{
    accounts::require_vendor, runtime::LarchRuntime, vendor_reviewers::PanelCall,
};
use larch_core::{
    VendorSessionHandle,
    audit_epic_run::{
        decisions::{DECISIONS_FILE, above_zero},
        figures::FIGURES_FILE,
        panel::{
            PANEL_DIR, PROPOSAL_FILE, REVIEW_BRIEF, REVIEW_SECONDS_SETTING, VOTE_BRIEF,
            VOTE_SECONDS_SETTING, answer::review_text, prompt, review_seconds, vote_seconds,
        },
        read_run,
        settings::ENV_PREFIX,
        vote::{
            LIST_FILE, ROSTER,
            ballot::vote_text,
            list::List,
            thread::{thread_file, vote_file},
        },
    },
    implement_epic::{
        cost::cli::{baseline, total_line},
        panel_pins::{Cli, PanelPins, Pin, Role},
        panel_sessions, read_optional,
        settings::{ProbeLimits, grace_setting, probe_limits, reviewers_setting},
        table::one_line,
    },
    reviewer_panel::{Outcome as CallOutcome, PanelUsage, check_request},
};
use snapshot::Tree;
use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

/// The exit of a call that failed: the skill runs it once more.
const FAILED_EXIT: u8 = 2;
/// One row a call that ran a CLI, in the reviewer's directory.
const USAGE_FILE: &str = "usage.tsv";
const USAGE_HEADER: &str = "role\tround\tmodel\tinput\tcache_read\tcache_write\tcache_write_1h\toutput\treasoning\tseconds\tstart\tend\toutcome\tbilling";
/// What the transport writes in the reviewer's directory at every call.
const TRANSPORT_FILES: [&str; 6] = [
    "create-chat.stdout",
    "create-chat.stderr",
    "call.stdout",
    "call.stderr",
    "last-message.txt",
    "answer.md",
];
/// The running totals a Codex thread reported, a resumed call's baseline.
const TOTALS_FILE: &str = "codex-totals.tsv";

#[derive(Args)]
pub struct PanelArgs {
    /// The run directory, after `decisions`, with its `proposal.md`.
    #[arg(long)]
    pub run: Option<PathBuf>,
    /// The reviewer: `codex`, `sonnet`, `opus` or `fable`.
    #[arg(long)]
    pub reviewer: Option<String>,
    /// The reviewer's role: `review` or `vote`.
    #[arg(long)]
    pub role: Option<String>,
    /// The round: 1 for a review, the vote's for a vote.
    // A negative round is refused by the check, as every wrong one is.
    #[arg(long, allow_negative_numbers = true)]
    pub round: Option<String>,
}

/// What a call is staged with beside its brief and the head, by name.
type Inputs = Vec<(&'static str, String)>;

/// What the reviewer is called for.
enum Task {
    Review,
    /// Its vote in round `round`, on the items of `thread`.
    Vote {
        round: usize,
        thread: List,
    },
}

impl Task {
    const fn role(&self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Vote { .. } => "vote",
        }
    }

    const fn round(&self) -> usize {
        match self {
            Self::Review => 1,
            Self::Vote { round, .. } => *round,
        }
    }

    /// Its name in the reviewer's directory and the clone: `review-1`,
    /// `vote-<k>`.
    fn name(&self) -> String {
        format!("{}-{}", self.role(), self.round())
    }

    /// The setting of its time limit.
    const fn seconds_setting(&self) -> &'static str {
        match self {
            Self::Review => REVIEW_SECONDS_SETTING,
            Self::Vote { .. } => VOTE_SECONDS_SETTING,
        }
    }
}

/// A call every refusal has passed.
struct Request {
    run: PathBuf,
    task: Task,
    cli: Cli,
    pins: PanelPins,
    pin: Pin,
    limits: ProbeLimits,
    probe_limits: ProbeLimits,
    /// What is staged beside the brief and the head, by name.
    inputs: Inputs,
    session: Option<VendorSessionHandle>,
}

impl Request {
    /// Check the arguments and read the files a review needs.
    ///
    /// # Errors
    /// Refuses every case of the command's refusal list.
    fn read(args: &PanelArgs) -> Result<Self, String> {
        let env = |name: &str| bindings::env(name);
        let reviewer = required(args.reviewer.as_ref(), "reviewer")?;
        let cli = Cli::parse(reviewer)
            .filter(|cli| ROSTER.contains(cli))
            .ok_or_else(|| {
                format!(
                    "--reviewer `{}` is no reviewer (codex, sonnet, opus, fable)",
                    one_line(reviewer)
                )
            })?;
        let role = required(args.role.as_ref(), "role")?;
        if !["review", "vote"].contains(&role.as_str()) {
            return Err(format!(
                "--role `{}` is no role (review, vote)",
                one_line(role)
            ));
        }
        let round = required(args.round.as_ref(), "round")?;
        if role == "review" && round != "1" {
            return Err(format!(
                "--round `{}`: a review's round is always 1",
                one_line(round)
            ));
        }
        let round = above_zero(round)
            .ok_or_else(|| format!("--round `{}` is no whole number above 0", one_line(round)))?;
        let run = required(args.run.as_ref(), "run")?;
        let run =
            std::path::absolute(run).map_err(|error| format!("{}: {error}", run.display()))?;
        read_run(&run)?;
        let (task, inputs) = if role == "review" {
            (Task::Review, review_inputs(&run)?)
        } else {
            vote_inputs(&run, round)?
        };
        let limits = ProbeLimits {
            probe: match task {
                Task::Review => review_seconds(env)?,
                Task::Vote { .. } => vote_seconds(env)?,
            },
            grace: grace_setting(env)?,
        };
        let probe_limits = probe_limits(env)?;
        let pins = read_pins(reviewers_setting(env))?;
        let panel_role = match task {
            Task::Review => Role::Review,
            Task::Vote { .. } => Role::Discuss,
        };
        let pin = pins.pin(panel_role, cli).cloned().ok_or_else(|| {
            format!(
                "reviewers.tsv pins no model for {} {}",
                panel_role.as_str(),
                cli.as_str()
            )
        })?;
        check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
        let kept = session_path(&run, cli);
        let session = read_optional(&kept)?
            .map(|text| {
                let file = kept.display().to_string();
                vendor_handle(cli, &file, &panel_sessions::session_id(&file, &text)?)
            })
            .transpose()?;
        Ok(Self {
            run,
            task,
            cli,
            pins,
            pin,
            limits,
            probe_limits,
            inputs,
            session,
        })
    }

    /// The reviewer's own directory.
    fn dir(&self) -> PathBuf {
        self.run.join(PANEL_DIR).join(self.cli.as_str())
    }

    fn output(&self) -> PathBuf {
        self.run.join(match self.task {
            Task::Review => format!("review-{}.md", self.cli.as_str()),
            Task::Vote { round, .. } => vote_file(round, self.cli.as_str()),
        })
    }

    /// Record a failed call: its reason a line of `<task>.failed`, exit 2.
    fn failed(&self, mut lines: Vec<String>, why: &str) -> Verb {
        let why = one_line(why);
        append(
            &self.dir().join(format!("{}.failed", self.task.name())),
            None,
            &why,
        )?;
        lines.push(format!("failed {why}"));
        Ok(Outcome::with_code(lines, FAILED_EXIT))
    }
}

/// Make the directory `name` of the run's panel. The panel's and it must be
/// directories of the run's own: a symlink could lead every write and removal
/// out of the run directory.
///
/// # Errors
/// Refuses either one that is no directory, or can't be made.
fn make_dir(run: &Path, name: &str) -> Result<PathBuf, String> {
    let panel = run.join(PANEL_DIR);
    let dir = panel.join(name);
    for path in [&panel, &dir] {
        let named = |error: io::Error| format!("{}: {error}", path.display());
        match fs::create_dir(path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(named(error));
            }
            _ => {}
        }
        let kind = fs::symlink_metadata(path).map_err(named)?;
        if kind.is_symlink() {
            return Err(format!("{} is a symlink", path.display()));
        }
        if !kind.is_dir() {
            return Err(format!("{} is no directory", path.display()));
        }
    }
    Ok(dir)
}

/// The file `name` of the run directory, which `writer` writes, not empty.
fn filled(run: &Path, name: &str, writer: &str) -> Result<String, String> {
    read_optional(&run.join(name))?
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("no {}, or it is empty: {writer}", run.join(name).display()))
}

/// What a review is staged with, by name.
fn review_inputs(run: &Path) -> Result<Inputs, String> {
    let mut inputs = Vec::new();
    for (name, writer) in [
        (PROPOSAL_FILE, "the session writes it"),
        (DECISIONS_FILE, "run larch audit-epic-run decisions first"),
    ] {
        inputs.push((name, filled(run, name, writer)?));
    }
    if let Some(figures) = read_optional(&run.join(FIGURES_FILE))? {
        inputs.push((FIGURES_FILE, figures));
    }
    Ok(inputs)
}

/// The vote of `round`, and what it is staged with, by name: the list, the
/// thread, and what a review reads, for a voter with no session to resume.
fn vote_inputs(run: &Path, round: usize) -> Result<(Task, Inputs), String> {
    let text = filled(
        run,
        &thread_file(round),
        "run larch audit-epic-run thread first",
    )?;
    let thread = List::parse(&text);
    let mut inputs = vec![
        (LIST_FILE, filled(run, LIST_FILE, "the session writes it")?),
        ("thread.md", text),
    ];
    for name in [PROPOSAL_FILE, DECISIONS_FILE, FIGURES_FILE] {
        if let Some(text) = read_optional(&run.join(name))? {
            inputs.push((name, text));
        }
    }
    Ok((Task::Vote { round, thread }, inputs))
}

/// The file a reviewer's session is kept in for the whole audit.
fn session_path(run: &Path, cli: Cli) -> PathBuf {
    run.join(PANEL_DIR)
        .join(format!("session-{}", cli.as_str()))
}

/// Append `line` to `path`, a new file starting with `header`.
fn append(path: &Path, header: Option<&str>, line: &str) -> Result<(), String> {
    let mut text = header
        .filter(|_| !path.exists())
        .map_or_else(String::new, |header| format!("{header}\n"));
    text.push_str(line);
    text.push('\n');
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// `panel`: one reviewer's review of the audit, or its vote in one round.
pub fn panel(args: &PanelArgs) -> Verb {
    let mut request = Request::read(args)?;
    let output = request.output();
    match fs::symlink_metadata(&output) {
        Ok(meta) if meta.is_file() => {
            return Ok(Outcome::ok(vec![format!("kept {}", output.display())]));
        }
        Ok(_) => return Err(format!("{} is no regular file", output.display())),
        Err(_) => {}
    }
    let dir = make_dir(&request.run, request.cli.as_str())?;
    let account = EpicAccount::of_audit(&request.run)?;
    // Until this call has ended, its login must stay the account's.
    let before = call_environment().accounts;
    let _running = match before {
        Ok(_) => account.running(&before)?,
        Err(_) => None,
    };
    // Read again: an operator's file that changed before that was recorded is
    // refused.
    let accounts = &call_environment().accounts;
    // Asked on a resume too: the login may have become another's since.
    let holder = match owner(accounts, request.cli) {
        Ok(holder) => holder,
        Err(why) => return request.failed(Vec::new(), &format!("unavailable {why}")),
    };
    if let Some(session) = &request.session
        && !account.is_held_by(session.session_id(), &holder)?
    {
        // Another account's conversation, or none's: a new one starts.
        let kept = session_path(&request.run, request.cli);
        fs::remove_file(&kept).map_err(|error| format!("{}: {error}", kept.display()))?;
        request.session = None;
    }
    if request.session.is_none()
        && let Some(why) = unavailable(&request)?
    {
        return request.failed(Vec::new(), &format!("unavailable {why}"));
    }
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    let outcome = runtime.block_on(async {
        let tree = snapshot::reviewer_tree(&request.run, &dir).await?;
        call(&request, &tree).await
    })?;
    if let Some(id) = read_optional(&session_path(&request.run, request.cli))? {
        account.keep_for(id.lines().next().unwrap_or_default().trim(), &holder)?;
    }
    Ok(outcome)
}

/// Why the reviewer can't be called, by `/implement-epic`'s probe of its CLI
/// and this call's pin alone; `None` when it can.
fn unavailable(request: &Request) -> Result<Option<String>, String> {
    let probes = probe(
        &request.pins.only(request.pin.role, request.cli),
        &request.probe_limits,
        |_| Ok(()),
    )?;
    Ok(probes
        .into_iter()
        .find(|probe| probe.cli == request.cli)
        .and_then(|probe| probe.unavailable))
}

/// Write what the reviewer reads into a fresh `<clone>/.git/scratch/<task>`.
fn stage(request: &Request, tree: &Tree, clone: &Path) -> Result<PathBuf, String> {
    let head = format!("{}\n", tree.head);
    let brief = match request.task {
        Task::Review => REVIEW_BRIEF,
        Task::Vote { .. } => VOTE_BRIEF,
    };
    let mut files = vec![("brief.md", brief), ("head", head.as_str())];
    files.extend(
        request
            .inputs
            .iter()
            .map(|(name, text)| (*name, text.as_str())),
    );
    write_stage(clone, &request.task.name(), &files)
}

/// Write `files` into a fresh `<clone>/.git/scratch/<name>`, `clone` a real
/// path.
///
/// # Errors
/// Refuses, before anything is written or removed, a `.git` or a `scratch`
/// that is a link.
pub fn write_stage(clone: &Path, name: &str, files: &[(&str, &str)]) -> Result<PathBuf, String> {
    let failed = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    let git = clone.join(".git");
    let scratch = git.join("scratch");
    // An audit with no source commit has a bare directory for a clone.
    for dir in [&git, &scratch] {
        match fs::create_dir(dir) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(failed(dir, error));
            }
            _ if real_dir(dir)? != *dir => {
                return Err(format!(
                    "{} leads out of its clone by a link",
                    dir.display()
                ));
            }
            _ => {}
        }
    }
    let stage = scratch.join(name);
    match fs::remove_dir_all(&stage) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(failed(&stage, error));
        }
        _ => {}
    }
    fs::create_dir_all(&stage).map_err(|error| failed(&stage, error))?;
    for (name, text) in files {
        let path = stage.join(name);
        fs::write(&path, text).map_err(|error| failed(&path, error))?;
    }
    Ok(stage)
}

/// Move what an earlier attempt's call left in `dir` to a new `attempt-<n>`
/// there, before this call uses the names again.
fn set_aside(dir: &Path) -> Result<(), String> {
    let left: Vec<&str> = TRANSPORT_FILES
        .into_iter()
        .filter(|name| dir.join(name).symlink_metadata().is_ok())
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    let mut attempt = 1;
    let to = loop {
        let to = dir.join(format!("attempt-{attempt}"));
        match fs::create_dir(&to) {
            Ok(()) => break to,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(error) => return Err(format!("{}: {error}", to.display())),
        }
    };
    for name in left {
        let from = dir.join(name);
        fs::rename(&from, to.join(name)).map_err(|error| format!("{}: {error}", from.display()))?;
    }
    Ok(())
}

/// Call the reviewer in its clone and write its review or its vote.
async fn call(request: &Request, tree: &Tree) -> Verb {
    let clone = real_dir(&tree.clone)?;
    let stage = stage(request, tree, &clone)?;
    let dir = real_dir(&request.dir())?;
    let given = call_environment();
    require_vendor(&given.accounts, request.cli.program())?;
    let session = request.session.as_ref();
    let totals = read_optional(&dir.join(TOTALS_FILE))?.unwrap_or_default();
    set_aside(&dir)?;
    let mut stop = Stop::new(stop_signal());
    // The first look catches the signals: from here on one ends the call as
    // `stopped`, and its CLI with it.
    let _ = stop.arrived().await;
    let called = run_call(
        &PanelCall {
            cli: request.cli,
            model: &request.pin.model,
            effort: request.pin.effort.as_deref().unwrap_or("-"),
            workdir: &clone,
            prompt: &prompt(&stage, &clone),
            session,
            limits: &request.limits,
            output_dir: &dir,
            environment: &given.variables,
            codex_env_key: given.codex_env_key,
            codex_route: given.codex_route,
            codex_baseline: session.map_or_else(PanelUsage::default, |handle| {
                baseline(handle.session_id(), totals.lines())
            }),
        },
        &mut stop,
    )
    .await?;
    let kept = session_path(&request.run, request.cli);
    let outcome = &called.result.outcome;
    match (outcome, &called.result.session_id) {
        (CallOutcome::Answered, Some(id)) => write_atomic(&kept, &format!("{id}\n"))?,
        // The retry starts a new session.
        (CallOutcome::SessionLost, _) => {
            fs::remove_file(&kept).map_err(|error| format!("{}: {error}", kept.display()))?;
        }
        _ => {}
    }
    // An unwritten row is said, and costs no reviewer its answer.
    let mut lines = Vec::new();
    if let Err(why) = record_usage(
        &dir,
        (request.task.role(), request.task.round()),
        &request.pin.model,
        &called,
    ) {
        lines.push(format!("unrecorded {}", one_line(&why)));
    }
    if *outcome != CallOutcome::Answered {
        let setting = format!("{ENV_PREFIX}{}", request.task.seconds_setting());
        let why = transport_reason(&called.result, request.cli, &setting);
        return request.failed(lines, &why);
    }
    let answer = &called.result.answer;
    let checked = match &request.task {
        Task::Review => review_text(answer, &tree.head, tree.shipped),
        Task::Vote { thread, .. } => vote_text(answer, &tree.head, tree.shipped, thread),
    };
    let text = match checked {
        Ok(text) => text,
        Err(why) => return request.failed(lines, &format!("malformed answer: {why}")),
    };
    // Linked into place whole: of two calls, the first answer wins.
    let output = request.output();
    let word = match link_whole(&output, &text)? {
        Ok(()) => "wrote",
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => "kept",
        Err(error) => return Err(format!("{}: {error}", output.display())),
    };
    lines.push(format!("{word} {}", output.display()));
    Ok(Outcome::ok(lines))
}

/// Keep the call's tokens and billing mode beside its output, and a Codex
/// thread's running total, the next call's baseline.
pub fn record_usage(
    dir: &Path,
    (role, round): (&str, usize),
    model: &str,
    called: &Called,
) -> Result<(), String> {
    let result = &called.result;
    let usage = &result.usage;
    let mut row = vec![role.to_owned(), round.to_string(), model.to_owned()];
    row.extend(
        [
            usage.input,
            usage.cache_read,
            usage.cache_write,
            usage.cache_write_1h,
            usage.output,
            usage.reasoning,
            called.seconds,
        ]
        .map(|number| number.to_string()),
    );
    row.extend([
        called.start.clone(),
        called.end.clone(),
        result.outcome.as_str().to_owned(),
        result.billing.as_str().to_owned(),
    ]);
    append(&dir.join(USAGE_FILE), Some(USAGE_HEADER), &row.join("\t"))?;
    let total = result.codex_total.unwrap_or(result.usage);
    match &result.codex_thread {
        Some(thread) if !total.is_zero() => {
            append(&dir.join(TOTALS_FILE), None, &total_line(thread, &total))
        }
        _ => Ok(()),
    }
}
