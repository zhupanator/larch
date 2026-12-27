//! `run-and-debug review`: one round of a repair's review, to its end.
//!
//! Every file of a round is linked into place once, so the same command again
//! goes on where a stopped one ended and repeats no answered call.

use crate::{
    audit_epic_run_commands::panel::{record_usage, write_stage},
    implement_epic_commands::{
        Outcome, Verb,
        account::{EpicAccount, owner},
        bindings,
        locks::link_whole,
        real_dir,
        review_cli::{
            Called, ReviewClone, Stop, call_environment, run_call, stop_signal, transport_reason,
        },
        reviewers::read_pins,
    },
};
use clap::Args;
use larch_adapters::{
    accounts::require_vendor, runtime::LarchRuntime, vendor_reviewers::PanelCall,
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        checks::Files,
        inputs::Inputs,
        panel_answer::{CheckGround, Grammar, file_name, file_text},
        panel_pins::{Cli, PanelPins, Role},
        settings::{ProbeLimits, cli_limits, reviewers_setting},
        sorting::{
            Route,
            record::{Batch, State, retained},
        },
        table::one_line,
    },
    reviewer_panel::{Outcome as CallOutcome, PanelUsage, check_request},
    run_and_debug::{
        REVIEWER, answered, brief, head_of, highest, inputs, judge_brief, numbers, older,
        older_file, open_file, open_list, role,
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The exit of a round with no review: no verdict on the repair.
const FAILED_EXIT: u8 = 2;
/// The setting of a call's time limit, `/implement-epic`'s own.
const LIMIT_SETTING: &str = "LARCH_IMPLEMENT_EPIC_CLI_SECONDS";

#[derive(Args)]
pub struct ReviewArgs {
    /// The review's own directory, outside the clone; made when missing.
    #[arg(long)]
    pub dir: PathBuf,
    /// The repair's clone, checked out at the commit to review.
    #[arg(long)]
    pub clone: PathBuf,
    /// The target branch's commit; the change is read from the merge base.
    #[arg(long)]
    pub base: String,
    /// The bug report with its fix plan, free of client material.
    #[arg(long)]
    pub report: PathBuf,
    /// 1 for the review, then one more for each check.
    #[arg(long)]
    pub round: u32,
    /// From round 2: the answers to what the last round left open.
    #[arg(long)]
    pub answers: Option<PathBuf>,
}

/// What a round's calls share.
struct Round<'a> {
    dir: &'a Path,
    clone: &'a Path,
    number: u32,
    /// Staged for every call, by name.
    given: Vec<(&'static str, String)>,
    pins: PanelPins,
    limits: ProbeLimits,
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The review's files, by name.
fn files(dir: &Path) -> Result<Files, String> {
    let failed = |error: io::Error| format!("{}: {error}", dir.display());
    let mut files = Files::new();
    for entry in fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".md") {
            files.insert(name, read(&entry.path())?);
        }
    }
    Ok(files)
}

/// Link `text` into place as `name`. The first stands: one there with another
/// text is refused.
fn keep(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let path = dir.join(name);
    match link_whole(&path, text)? {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if read(&path)? == text {
                Ok(())
            } else {
                Err(format!(
                    "{} was made of something else: take the next round",
                    path.display()
                ))
            }
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The clean clone's head and the change's merge base.
fn revisions(clone: &ReviewClone, base: &str) -> Result<(String, String), String> {
    let repository = clone.repository()?;
    let status = repository
        .local_status(&StatusOptions {
            pathspecs: Vec::new(),
            include_untracked: true,
            include_ignored: false,
        })
        .map_err(|error| format!("cannot read the clone's status: {error}"))?;
    if status.is_dirty() || !status.untracked.is_empty() {
        return Err("the clone has uncommitted work: commit it first".to_owned());
    }
    let id = |name: &str| {
        repository
            .resolve_revision(&Revision::new(name))
            .map_err(|error| format!("cannot read {name} in the clone: {error}"))
    };
    let head = id("HEAD")?;
    let base = repository
        .merge_base(&id(base)?, &head)
        .map_err(|error| format!("no merge base of {base} and HEAD: {error}"))?;
    if base == head {
        return Err("the clone's HEAD holds no change against --base".to_owned());
    }
    Ok((base.to_hex(), head.to_hex()))
}

/// Review the repair at the clone's head. The last line is `agreed <head>`,
/// `open <file>: <n>` or, with no review, `failed <why>`.
pub fn review(args: &ReviewArgs) -> Verb {
    let env = |name: &str| bindings::env(name);
    if args.round == 0 {
        return Err("--round starts at 1".to_owned());
    }
    let clone = real_dir(&args.clone)?;
    if !clone.join(".git").is_dir() {
        return Err(format!("{} is no clone of its own", clone.display()));
    }
    fs::create_dir_all(&args.dir).map_err(|error| format!("{}: {error}", args.dir.display()))?;
    let dir = real_dir(&args.dir)?;
    if dir.starts_with(&clone) {
        return Err("--dir is inside the clone, where the judge would read it".to_owned());
    }
    let report = read(&args.report)?;
    let before = files(&dir)?;
    let mut answers = String::new();
    let mut open = String::new();
    if args.round > 1 {
        let last = open_file(args.round - 1);
        open.clone_from(
            before
                .get(&last)
                .ok_or_else(|| format!("round {} has not ended: no {last}", args.round - 1))?,
        );
        if let Some(path) = &args.answers {
            answers = read(path)?;
        }
        answered(&open, &answers)?;
    } else if args.answers.is_some() {
        return Err("round 1 has no findings to answer".to_owned());
    }
    let read_clone = ReviewClone::new(&clone);
    let (base, head) = revisions(&read_clone, &args.base)?;
    let bound = inputs(args.round, (&base, &head), &report, &answers);
    keep(&dir, &Inputs::file(args.round), &bound)?;
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    let diff = |from: &str| {
        runtime
            .block_on(read_clone.diff(from, &head, &[], false))
            .map(|diff| String::from_utf8_lossy(&diff).into_owned())
    };
    let mut round = Round {
        dir: &dir,
        clone: &clone,
        number: args.round,
        given: vec![("report.md", report), ("diff.patch", diff(&base)?)],
        pins: read_pins(reviewers_setting(env))?,
        limits: cli_limits(env)?,
    };
    let judged = round.given.clone();
    round.given.push(("heads", format!("{head}\n")));
    let top = highest(&before, args.round);
    if args.round > 1 {
        let last = head_of(&before, args.round - 1).ok_or("the last round has no record")?;
        round.given.extend([
            ("fix.patch", diff(last)?),
            ("findings.md", open.clone()),
            ("answers.md", answers),
            ("highest", format!("{top}\n")),
        ]);
    }
    let grammar = if args.round == 1 {
        Grammar::Review
    } else {
        Grammar::Check(CheckGround {
            findings: &open,
            highest: top,
            checked_by: None,
        })
    };
    let mut lines = Vec::new();
    if let Some(why) = round.reviewed(&runtime, (&head, &grammar), &mut lines)? {
        lines.push(format!("failed {why}"));
        return Ok(Outcome::with_code(lines, FAILED_EXIT));
    }
    round.given = judged;
    if !round.sorted(&runtime, (&base, &head), &mut lines)? {
        lines.push("failed stopped".to_owned());
        return Ok(Outcome::with_code(lines, FAILED_EXIT));
    }
    if revisions(&read_clone, &args.base)? != (base, head.clone()) {
        return Err("the clone moved during the review: take the next round".to_owned());
    }
    let now = files(&dir)?;
    let answer = file_name(role(args.round), &args.round.to_string(), REVIEWER.as_str());
    let text = now.get(&answer).ok_or_else(|| format!("no {answer}"))?;
    let left = open_list(&retained(&now, args.round, REVIEWER.as_str(), text)?);
    let name = open_file(args.round);
    keep(&dir, &name, &left)?;
    let count = numbers(&left).len();
    lines.push(if count == 0 {
        format!("agreed {head}")
    } else {
        format!("open {}: {count}", dir.join(name).display())
    });
    Ok(Outcome::ok(lines))
}

impl Round<'_> {
    /// Have the reviewer's answer, asked for at most twice; why there is none.
    fn reviewed(
        &self,
        runtime: &LarchRuntime,
        (head, grammar): (&str, &Grammar<'_>),
        lines: &mut Vec<String>,
    ) -> Result<Option<String>, String> {
        let role = role(self.number);
        let name = file_name(role, &self.number.to_string(), REVIEWER.as_str());
        if self.dir.join(&name).is_file() {
            return Ok(None);
        }
        let mut why = String::new();
        for attempt in 1..=2 {
            let called = self.call(
                runtime,
                (role, REVIEWER, attempt),
                &brief(self.number),
                lines,
            )?;
            why = match called.result.outcome {
                CallOutcome::Answered => {
                    match file_text(&called.result.answer, &[Some(head.to_owned())], grammar) {
                        Ok(text) => {
                            keep(self.dir, &name, &text)?;
                            return Ok(None);
                        }
                        Err(why) => format!("malformed answer: {}", one_line(&why)),
                    }
                }
                CallOutcome::Stopped => return Ok(Some("stopped".to_owned())),
                _ => one_line(&transport_reason(&called.result, REVIEWER, LIMIT_SETTING)),
            };
            lines.push(format!("attempt {attempt} {why}"));
            if matches!(called.result.outcome, CallOutcome::NotLoggedIn) {
                break;
            }
        }
        Ok(Some(why))
    }

    /// Have the round's new findings sorted; false when that was stopped.
    fn sorted(
        &self,
        runtime: &LarchRuntime,
        change: (&str, &str),
        lines: &mut Vec<String>,
    ) -> Result<bool, String> {
        loop {
            let files = files(self.dir)?;
            let Some(batch) = Batch::of_round(&files, self.number)? else {
                return Ok(true);
            };
            let (cli, attempt) = match batch.state(&files)? {
                State::Due(cli, attempt) => (cli, attempt),
                State::Empty => return Ok(true),
                State::Ended(sorted) => {
                    keep(self.dir, &batch.file(), &sorted.text)?;
                    if let Some(text) = older(&sorted) {
                        let name = older_file(self.number);
                        keep(self.dir, &name, &text)?;
                        lines.push(format!("older {}", self.dir.join(name).display()));
                    }
                    let count = |route| sorted.routed(route).count();
                    lines.push(format!(
                        "{}: keep {} file {} discard {}",
                        if sorted.verdicts.is_some() {
                            "sorted"
                        } else {
                            "unfiltered"
                        },
                        count(Route::Keep),
                        count(Route::File),
                        count(Route::Discard),
                    ));
                    return Ok(true);
                }
            };
            let called = self.call(
                runtime,
                (Role::Sort, cli, attempt),
                &judge_brief(&batch, change),
                lines,
            )?;
            let result = match called.result.outcome {
                CallOutcome::Answered => Ok(called.result.answer.clone()),
                CallOutcome::Stopped => return Ok(false),
                // A login that ended spends no call.
                CallOutcome::NotLoggedIn => {
                    return Err(transport_reason(&called.result, cli, LIMIT_SETTING));
                }
                _ => Err(transport_reason(&called.result, cli, LIMIT_SETTING)),
            };
            let text = batch.call_text((&called.start, &called.end), &result);
            keep(self.dir, &batch.call_file((cli, attempt)), &text)?;
        }
    }

    /// One fresh, read-only call in the clone, its staged files removed after.
    fn call(
        &self,
        runtime: &LarchRuntime,
        (role, cli, attempt): (Role, Cli, u8),
        brief: &str,
        lines: &mut Vec<String>,
    ) -> Result<Called, String> {
        let pin = self.pins.pin(role, cli).ok_or_else(|| {
            format!(
                "reviewers.tsv pins no model for {} {}",
                role.as_str(),
                cli.as_str()
            )
        })?;
        check_request(cli, &pin.model, None).map_err(|error| error.to_string())?;
        let account = EpicAccount::of_audit(self.dir)?;
        // Until this call has ended, its login must stay the account's.
        let before = call_environment().accounts;
        let _running = match before {
            Ok(_) => account.running(&before)?,
            Err(_) => None,
        };
        let given = call_environment();
        owner(&given.accounts, cli)?;
        require_vendor(&given.accounts, cli.program())?;
        let output = (1..)
            .map(|call| {
                self.dir.join(format!(
                    "call-{}-{}-{attempt}-{call}",
                    self.number,
                    cli.as_str()
                ))
            })
            .find(|dir| !dir.exists())
            .ok_or("no free name for the call's output")?;
        fs::create_dir(&output).map_err(|error| format!("{}: {error}", output.display()))?;
        let mut staged = vec![("brief.md", brief)];
        staged.extend(self.given.iter().map(|(name, text)| (*name, text.as_str())));
        let stage = write_stage(self.clone, "repair-review", &staged)?;
        let prompt = format!(
            "Read {0}/brief.md first, and do what it says. What it names is in {0}/, beside it, and the code is the clone, {1}: read only those, write no file, and run no gh or glab. End with the answer it asks for.",
            stage.display(),
            self.clone.display()
        );
        let called = runtime.block_on(async {
            let mut stop = Stop::new(stop_signal());
            // The first look catches the signals.
            let _ = stop.arrived().await;
            run_call(
                &PanelCall {
                    cli,
                    model: &pin.model,
                    effort: pin.effort.as_deref().unwrap_or("-"),
                    workdir: self.clone,
                    prompt: &prompt,
                    session: None,
                    limits: &self.limits,
                    output_dir: &output,
                    environment: &given.variables,
                    codex_env_key: given.codex_env_key,
                    codex_route: given.codex_route,
                    codex_baseline: PanelUsage::default(),
                },
                &mut stop,
            )
            .await
        });
        fs::remove_dir_all(&stage).map_err(|error| format!("{}: {error}", stage.display()))?;
        let called = called?;
        let usage = (role.as_str(), usize::from(attempt));
        if let Err(why) = record_usage(self.dir, usage, &pin.model, &called) {
            lines.push(format!("unrecorded {}", one_line(&why)));
        }
        Ok(called)
    }
}
