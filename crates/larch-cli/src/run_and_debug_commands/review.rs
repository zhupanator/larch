//! `run-and-debug review`: one round of a repair's review, to its end.
//!
//! Every file of a round is linked into place once, so the same command again
//! goes on where a stopped one ended and repeats no answered call. A round
//! asked of something else before its end sets its files aside and starts
//! again, so nothing saved is used for inputs it does not answer.

use crate::programs::programs;
use crate::{
    audit_epic_run_commands::panel::{
        alone::{self, judged, signed_in},
        record_usage, write_stage,
    },
    implement_epic_commands::{
        Outcome, Verb, bindings,
        locks::link_whole,
        real_dir,
        review_cli::{Called, ReviewClone, pinned, real_clone, transport_reason},
        reviewers::read_pins,
    },
};
use clap::Args;
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    HeldFile, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        checks::Files,
        inputs::Inputs,
        panel_answer::{Grammar, file_text},
        panel_pins::{PanelPins, Pin, Role},
        settings::{ProbeLimits, cli_limits, reviewers_setting},
        sorting::{
            Route,
            record::{Batch, State},
        },
        table::one_line,
    },
    reviewer_panel::Outcome as CallOutcome,
    run_and_debug::{
        REVIEWER, answer_file, answered, brief, ended, grammar, head_of, highest, inputs,
        judge_brief, left_open, made_by, numbers, older, older_file, open_file, reviewer_pin,
        unusable,
    },
};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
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
    /// 1 for the review, then one more for each check. A round that had not
    /// ended when the clone moved is run again under its own number.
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
        if Path::new(&name).extension().is_some_and(|end| end == "md") {
            files.insert(name, read(&entry.path())?);
        }
    }
    Ok(files)
}

/// Hold the review directory: one review at a time works in it. The lock goes
/// with the file, also when the process is killed. A link there is refused, and
/// nothing is written (G-Sec-4).
pub fn held(dir: &Path) -> Result<HeldFile, String> {
    let (file, path) = lock_file(dir)?;
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    match HeldFile::try_lock(file) {
        Ok(held) => Ok(held),
        Err((_, fs::TryLockError::WouldBlock)) => {
            Err(format!("another review is running in {}", dir.display()))
        }
        Err((_, fs::TryLockError::Error(error))) => Err(failed(&error)),
    }
}

/// Hold the same lock once whoever has it is done, for writes that take no
/// longer than a moment.
///
/// # Errors
/// The lock's file can't be opened or locked.
pub fn held_in_turn(dir: &Path) -> Result<HeldFile, String> {
    let (file, path) = lock_file(dir)?;
    HeldFile::lock(file).map_err(|error| format!("{}: {error}", path.display()))
}

/// [`held_in_turn`] of a directory for this user alone, which is made if it isn't there.
///
/// # Errors
/// As [`held_in_turn`], and the directory can't be made.
pub fn made_and_held(dir: &Path) -> Result<HeldFile, String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    held_in_turn(dir)
}

fn lock_file(dir: &Path) -> Result<(fs::File, PathBuf), String> {
    let path = dir.join(".lock");
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
        .map_err(|error| failed(&error))?;
    if !file.metadata().map_err(|error| failed(&error))?.is_file() {
        return Err(failed(&"not a regular file"));
    }
    Ok((file, path))
}

/// Set aside what round `round` saved when it does not answer `asked`, the
/// round's record now and its head. Returns the line that says so.
///
/// # Errors
/// Refuses a round that has ended: its result stands.
fn set_aside(
    dir: &Path,
    files: &Files,
    round: u32,
    asked: (&str, &str),
) -> Result<Option<String>, String> {
    let Some(why) = unusable(files, round, asked) else {
        return Ok(None);
    };
    let open = open_file(round);
    if files.contains_key(&open) {
        ended(files, round)?;
        return Err(format!(
            "round {round} has ended, and {open} is its result for {why}: take the next round"
        ));
    }
    for number in 1..=u32::MAX {
        let to = dir.join(format!("aside-{round}-{number}"));
        match fs::create_dir(&to) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            made => made.map_err(|error| format!("{}: {error}", to.display()))?,
        }
        for name in made_by(files, round) {
            fs::rename(dir.join(name), to.join(name))
                .map_err(|error| format!("{name} to {}: {error}", to.display()))?;
        }
        return Ok(Some(format!("aside {}: {why}", to.display())));
    }
    Err(format!(
        "{}: no free name to set files aside",
        dir.display()
    ))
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
                    "{} was changed since this round made it: restore it, or review from round 1 in a new --dir",
                    path.display()
                ))
            }
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The clean clone's head and the change's merge base.
fn revisions(clone: &ReviewClone<'_>, base: &str) -> Result<(String, String), String> {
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
    let clone = real_clone(&args.clone)?;
    fs::create_dir_all(&args.dir).map_err(|error| format!("{}: {error}", args.dir.display()))?;
    let dir = real_dir(&args.dir)?;
    if dir.starts_with(&clone) {
        return Err("--dir is inside the clone, where the judge would read it".to_owned());
    }
    let _held = held(&dir)?;
    let report = read(&args.report)?;
    let before = files(&dir)?;
    let mut answers = String::new();
    let mut open = "";
    if args.round > 1 {
        open = ended(&before, args.round - 1)?;
        if let Some(path) = &args.answers {
            answers = read(path)?;
        }
        answered(open, &answers)?;
    } else if args.answers.is_some() {
        return Err("round 1 has no findings to answer".to_owned());
    }
    let runner = programs();
    let read_clone = ReviewClone::new(&clone, &runner);
    let (base, head) = revisions(&read_clone, &args.base)?;
    let bound = inputs(args.round, (&base, &head), &report, &answers);
    let mut lines = Vec::new();
    lines.extend(set_aside(&dir, &before, args.round, (&bound, &head))?);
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
            ("findings.md", open.to_owned()),
            ("answers.md", answers),
            ("highest", format!("{top}\n")),
        ]);
    }
    let grammar = grammar(args.round, open, top);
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
        return Err(format!(
            "the clone moved during the review: run round {} again to review its new head",
            args.round
        ));
    }
    let left = left_open(&files(&dir)?, args.round)?;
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
        let name = answer_file(self.number);
        // One that does not answer this round's record was set aside.
        if self.dir.join(&name).is_file() {
            return Ok(None);
        }
        let mut why = String::new();
        for attempt in 1..=2 {
            let called = self.call(
                runtime,
                (&reviewer_pin(self.number), attempt),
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
                (pinned(&self.pins, Role::Sort, cli)?, attempt),
                &judge_brief(&batch, change),
                lines,
            )?;
            let Some(result) = judged(&called, cli, LIMIT_SETTING)? else {
                return Ok(false);
            };
            let text = batch.call_text((&called.start, &called.end), &result);
            keep(self.dir, &batch.call_file((cli, attempt)), &text)?;
        }
    }

    /// One fresh, read-only call in the clone, its staged files removed after.
    fn call(
        &self,
        runtime: &LarchRuntime,
        (pin, attempt): (&Pin, u8),
        brief: &str,
        lines: &mut Vec<String>,
    ) -> Result<Called, String> {
        let cli = pin.cli;
        let (given, _running) = signed_in(self.dir, cli)?;
        let output = (1..=99)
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
        // Another review may run in the same clone, of another report.
        let name = format!("repair-review-{}", uuid::Uuid::new_v4().simple());
        let stage = write_stage(self.clone, &name, &staged)?;
        let prompt = format!(
            "Read {0}/brief.md first, and do what it says. What it names is in {0}/, beside it, and the code is the clone, {1}: read only those, write no file, and run no gh or glab. End with the answer it asks for.",
            stage.display(),
            self.clone.display()
        );
        let called = runtime.block_on(alone::call(
            pin,
            &given,
            &self.limits,
            (self.clone, &prompt, &output),
        ));
        fs::remove_dir_all(&stage).map_err(|error| format!("{}: {error}", stage.display()))?;
        let called = called?;
        let usage = (pin.role.as_str(), usize::from(attempt));
        if let Err(why) = record_usage(self.dir, usage, &pin.model, &called) {
            lines.push(format!("unrecorded {}", one_line(&why)));
        }
        Ok(called)
    }
}
