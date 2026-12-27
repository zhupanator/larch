//! `reviewers`: probe the review panel's CLIs against the pins in
//! `reviewers.tsv` (#9176). A new command, read by protocol 2 only.

use super::{
    Outcome, Run, Verb,
    account::{Change, EpicAccount, require_host},
    read_file,
};
use crate::agent_commands::with_reviewer_probe;
use crate::child_process::ShutdownScope;
use larch_adapters::{
    NoopProcessObserver, PanelProbeContext, TokioProcessRunner, account_health::AccountAdmission,
    probe_panel,
};
use larch_core::implement_epic::{
    panel_pins::{PanelPins, ReviewerProbe, report_lines},
    settings::{ProbeLimits, probe_limits, reviewers_setting},
    utc_now,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The run's reviewer log, one line per printed line.
pub const LOG: &str = "reviewers.log";

/// Probe the panel and print its lines; with `--run`, log them too.
///
/// # Errors
/// Refuses, probing nothing, a `--run` that is no run directory, a malformed
/// probe setting, or a pins file that is missing or broken.
pub fn reviewers(run: Option<&Path>, replace_account: bool) -> Verb {
    let run = run.map(Run::open).transpose()?;
    let lookup = |name: &str| super::bindings::env(name);
    let limits = probe_limits(lookup)?;
    let pins = read_pins(reviewers_setting(lookup))?;
    let account = run.as_ref().map(EpicAccount::of).transpose()?;
    if let Some(account) = account.as_ref().filter(|_| replace_account) {
        account.replace(&super::review_cli::call_environment().accounts)?;
    }
    let (probes, admission) = probe_bound(account.as_ref(), &pins, &limits)?;
    if let Some(account) = &account {
        account.bind(&super::review_cli::call_environment().accounts)?;
        account.bind_identities(&admission)?;
    }
    let lines = report_lines(&probes);
    if let Some(run) = run {
        append_log(&run.dir.join(LOG), &utc_now(), &lines)?;
    }
    Ok(Outcome::ok(lines))
}

/// Probe the panel once this process's account, and the identity of each of its
/// logins, are shown to be `account`'s, an epic's, or it has none yet. Records
/// nothing: a start that is refused after this binds the epic to no account.
///
/// # Errors
/// As [`probe`], and refuses another account or identity than the epic's.
pub fn probe_bound(
    account: Option<&EpicAccount>,
    pins: &PanelPins,
    limits: &ProbeLimits,
) -> Result<(Vec<ReviewerProbe>, AccountAdmission), String> {
    if let Some(account) = account {
        account.check(&super::review_cli::call_environment().accounts)?;
    }
    let mut admitted = AccountAdmission::default();
    let probes = probe(pins, limits, |admission| {
        admitted = admission.clone();
        account.map_or(Ok(()), |account| account.check_identities(admission))
    })?;
    Ok((probes, admitted))
}

/// The panel `loop-start` asks, and what it does with the account it was asked
/// under once nothing else can refuse the start.
pub trait StartPanel {
    /// # Errors
    /// Says why no session may start.
    fn probe(&self) -> Result<Vec<ReviewerProbe>, String>;

    /// Hold the epic to the account, before a session is given its work.
    /// `lock` is what the epic's loop holds while it runs.
    ///
    /// # Errors
    /// Says why it can't be held to it.
    fn bind(&self, _lock: &Path) -> Result<(), String> {
        Ok(())
    }

    /// Undo what [`Self::bind`] did, also one that failed: no session started.
    ///
    /// # Errors
    /// Says what is left of it.
    fn unbind(&self) -> Result<(), String> {
        Ok(())
    }
}

impl<F: Fn() -> Result<Vec<ReviewerProbe>, String>> StartPanel for F {
    fn probe(&self) -> Result<Vec<ReviewerProbe>, String> {
        self()
    }
}

/// The panel of an epic's `loop-start`.
pub struct EpicPanel<'a> {
    account: &'a EpicAccount,
    settings: &'a dyn Fn() -> Result<(PanelPins, ProbeLimits), String>,
    admitted: RefCell<AccountAdmission>,
    changes: RefCell<Vec<Change>>,
}

impl<'a> EpicPanel<'a> {
    pub fn new(
        account: &'a EpicAccount,
        settings: &'a dyn Fn() -> Result<(PanelPins, ProbeLimits), String>,
    ) -> Self {
        Self {
            account,
            settings,
            admitted: RefCell::default(),
            changes: RefCell::default(),
        }
    }
}

impl StartPanel for EpicPanel<'_> {
    fn probe(&self) -> Result<Vec<ReviewerProbe>, String> {
        let (pins, limits) = (self.settings)()?;
        let (probes, admission) = probe_bound(Some(self.account), &pins, &limits)?;
        // The session is paid for by the host's login.
        require_host(&super::review_cli::call_environment().accounts, &admission)?;
        self.admitted.replace(admission);
        Ok(probes)
    }

    fn bind(&self, lock: &Path) -> Result<(), String> {
        self.account.bind_start(
            || super::review_cli::call_environment().accounts,
            &self.admitted.borrow(),
            lock,
            &mut self.changes.borrow_mut(),
        )
    }

    fn unbind(&self) -> Result<(), String> {
        self.account.undo(self.changes.take())
    }
}

/// The pins: the shipped file, or the file `REVIEWERS` names.
///
/// # Errors
/// Names a file that can't be read, or the table's faults.
pub fn read_pins(path: Option<String>) -> Result<PanelPins, String> {
    match path {
        None => PanelPins::shipped().map_err(|why| format!("the shipped reviewers.tsv: {why}")),
        Some(path) => {
            let path = PathBuf::from(path);
            let text = read_file(&path)?;
            PanelPins::parse(&text).map_err(|why| format!("{}: {why}", path.display()))
        }
    }
}

/// Probe the panel with this process's environment, or a test thread's own,
/// read as `agent check-reviewers` reads it.
///
/// # Errors
/// Names a probe that could not start: no runtime, working directory,
/// temporary root, or `HOME`; or why `admit` refused what the logins said.
/// Under configured accounts each login is asked who it is first.
pub fn probe(
    pins: &PanelPins,
    limits: &ProbeLimits,
    admit: impl FnOnce(&AccountAdmission) -> Result<(), String>,
) -> Result<Vec<ReviewerProbe>, String> {
    with_reviewer_probe(
        "implement-epic reviewers",
        false,
        false,
        &BTreeMap::new(),
        super::bindings::env_os,
        |runtime, config, reviewers, admission| {
            let given = super::review_cli::call_environment();
            let context = PanelProbeContext {
                reviewers,
                retry_limits: config.retry_limits,
                limits,
                environment: &given.variables,
                refused: &admission.refused,
            };
            let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
            let scope = ShutdownScope::enter();
            for line in &admission.warnings {
                eprintln!("{line}");
            }
            admit(admission)?;
            Ok(runtime.block_on(probe_panel(&runner, pins, context, scope.cancellation())))
        },
    )?
}

/// Append `- <time> <line>` for each line.
///
/// # Errors
/// Names the file that could not be written.
pub fn append_log(path: &Path, time: &str, lines: &[String]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut text = String::new();
    for line in lines {
        let _ = writeln!(text, "- {time} {line}");
    }
    file.write_all(text.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}
