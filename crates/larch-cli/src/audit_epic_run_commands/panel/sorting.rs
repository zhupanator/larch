//! `audit-epic-run sort`: the independent judge of the reviews' bug claims,
//! before the vote (#9990).
//!
//! It merges the bugs every review raised and asks a fresh, read-only judge
//! about all of them once: Opus, its one retry, then Sonnet. Each ended call
//! is saved before the next starts, so the same command again goes on where
//! the last one stopped, and a decision once saved is never asked for again.

use super::{
    super::thread::{reviews, sort_files},
    CallOutcome, FAILED_EXIT, make_dir, record_usage, set_aside, snapshot, write_stage,
};
use crate::implement_epic_commands::{
    Outcome, Verb,
    account::{EpicAccount, owner},
    bindings,
    locks::link_whole,
    real_dir,
    review_cli::{Stop, call_environment, run_call, stop_signal, transport_reason},
    reviewers::read_pins,
};
use clap::Args;
use larch_adapters::{
    accounts::require_vendor, runtime::LarchRuntime, vendor_reviewers::PanelCall,
};
use larch_core::{
    audit_epic_run::{
        panel::{
            REVIEW_SECONDS_SETTING, review_seconds, sort_prompt,
            sorted::{batch, brief},
        },
        read_run,
        settings::ENV_PREFIX,
    },
    implement_epic::{
        panel_pins::{Cli, PanelPins, Role},
        settings::{ProbeLimits, grace_setting, reviewers_setting},
        sorting::{
            Route,
            record::{Batch, Sorted, State},
        },
        table::one_line,
    },
    reviewer_panel::{PanelUsage, check_request},
};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct SortArgs {
    /// The run directory, once each reviewer's review is written or out.
    #[arg(long)]
    pub run: PathBuf,
}

/// Sort the reviews' bugs to the end. The last line is `sorted …`,
/// `unfiltered …` when no judge answered, or `clean` with no bug to sort.
///
/// # Errors
/// Refuses, before a call, a review that is not done, an earlier call's file
/// of other claims, and a login that ended, which spends no call.
pub fn sort(args: &SortArgs) -> Verb {
    let env = |name: &str| bindings::env(name);
    let run = std::path::absolute(&args.run)
        .map_err(|error| format!("{}: {error}", args.run.display()))?;
    read_run(&run)?;
    let reviews = reviews(&run, 1)?;
    let Some(batch) = batch(&reviews) else {
        return Ok(Outcome::ok(vec!["clean".to_owned()]));
    };
    let judge = Judge {
        run: &run,
        batch: &batch,
        heads: reviews
            .iter()
            .filter_map(|(_, text)| text.lines().next()?.strip_prefix("head: "))
            .collect(),
        pins: read_pins(reviewers_setting(env))?,
        limits: ProbeLimits {
            probe: review_seconds(env)?,
            grace: grace_setting(env)?,
        },
    };
    let mut lines = Vec::new();
    loop {
        match batch.state(&sort_files(&run, &batch)?)? {
            State::Due(cli, attempt) => {
                if !judge.call((cli, attempt), &mut lines)? {
                    lines.push("stopped".to_owned());
                    return Ok(Outcome::with_code(lines, FAILED_EXIT));
                }
            }
            State::Ended(sorted) => {
                save(&run, &batch.file(), &sorted.text)?;
                // One there with another text is refused here as by `thread`.
                batch.read(
                    &sort_files(&run, &batch)?,
                    "the reviews' bugs are not sorted",
                )?;
                lines.extend(told(&run, &batch, &sorted));
                return Ok(Outcome::ok(lines));
            }
            // A batch has a claim; only a round may have none.
            State::Empty => return Ok(Outcome::ok(vec!["clean".to_owned()])),
        }
    }
}

/// Which findings the list leaves out, and the counts.
fn told(run: &Path, batch: &Batch, sorted: &Sorted) -> Vec<String> {
    let mut lines: Vec<String> = sorted
        .routed(Route::Discard)
        .flat_map(|claim| &claim.from)
        .map(|(reviewer, number)| format!("discarded {reviewer}-{number}"))
        .collect();
    let word = if sorted.verdicts.is_some() {
        "sorted"
    } else {
        "unfiltered"
    };
    lines.push(format!(
        "{word} {}: keep {} discard {}",
        run.join(batch.file()).display(),
        sorted.routed(Route::Keep).count(),
        sorted.routed(Route::Discard).count()
    ));
    lines
}

/// Link `text` into place as `name`; false when one is there: the first
/// stands, so a late answer replaces nothing.
fn save(run: &Path, name: &str, text: &str) -> Result<bool, String> {
    let file = run.join(name);
    match link_whole(&file, text)? {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

/// What every call of one sorting shares.
struct Judge<'a> {
    run: &'a Path,
    batch: &'a Batch,
    /// The revision each review was of.
    heads: Vec<&'a str>,
    pins: PanelPins,
    limits: ProbeLimits,
}

impl Judge<'_> {
    /// Make the due call and save how it ended; false when it was stopped,
    /// which spends no call.
    fn call(&self, (cli, attempt): (Cli, u8), lines: &mut Vec<String>) -> Result<bool, String> {
        let pin = self
            .pins
            .pin(Role::Sort, cli)
            .ok_or_else(|| format!("reviewers.tsv pins no model for sort {}", cli.as_str()))?;
        check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
        let dir = make_dir(self.run, &format!("sort-{}", cli.as_str()))?;
        let account = EpicAccount::of_audit(self.run)?;
        // Until this call has ended, its login must stay the account's.
        let before = call_environment().accounts;
        let _running = match before {
            Ok(_) => account.running(&before)?,
            Err(_) => None,
        };
        let given = call_environment();
        owner(&given.accounts, cli)?;
        require_vendor(&given.accounts, cli.program())?;
        let name = format!("sort-{attempt}");
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let called = runtime.block_on(async {
            let tree = snapshot::reviewer_tree(self.run, &dir).await?;
            if let Some(other) = self.heads.iter().find(|head| **head != tree.head) {
                return Err(format!(
                    "a review is of {}, and the audit's snapshot is {}",
                    one_line(other),
                    tree.head
                ));
            }
            let clone = real_dir(&tree.clone)?;
            let dir = real_dir(&dir)?;
            let stage = write_stage(
                &clone,
                &name,
                &[
                    ("brief.md", &brief(self.batch)),
                    ("head", &format!("{}\n", tree.head)),
                ],
            )?;
            set_aside(&dir)?;
            let mut stop = Stop::new(stop_signal());
            // The first look catches the signals.
            let _ = stop.arrived().await;
            run_call(
                &PanelCall {
                    cli,
                    model: &pin.model,
                    effort: pin.effort.as_deref().unwrap_or("-"),
                    workdir: &clone,
                    prompt: &sort_prompt(&stage, &clone),
                    session: None,
                    limits: &self.limits,
                    output_dir: &dir,
                    environment: &given.variables,
                    codex_env_key: given.codex_env_key,
                    codex_route: given.codex_route,
                    codex_baseline: PanelUsage::default(),
                },
                &mut stop,
            )
            .await
        })?;
        if let Err(why) = record_usage(&dir, ("sort", usize::from(attempt)), &pin.model, &called) {
            lines.push(format!("unrecorded {}", one_line(&why)));
        }
        let setting = format!("{ENV_PREFIX}{REVIEW_SECONDS_SETTING}");
        let result = match &called.result.outcome {
            CallOutcome::Answered => Ok(called.result.answer.clone()),
            CallOutcome::Stopped => return Ok(false),
            CallOutcome::NotLoggedIn => {
                return Err(transport_reason(&called.result, cli, &setting));
            }
            _ => Err(transport_reason(&called.result, cli, &setting)),
        };
        let text = self.batch.call_text((&called.start, &called.end), &result);
        let status = match (
            save(self.run, &self.batch.call_file((cli, attempt)), &text)?,
            text.contains("\nresult: ok\n"),
        ) {
            (false, _) => "kept",
            (true, true) => "ok",
            (true, false) => "failed",
        };
        lines.push(format!("call {} {attempt} {status}", cli.as_str()));
        Ok(true)
    }
}
