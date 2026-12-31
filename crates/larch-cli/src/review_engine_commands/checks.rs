//! `checks owed` and `checks vouch` (#10467): how the checks that a repository
//! demands stand for one tree, and the owner's word for an output that larch
//! doesn't know. Neither runs a check.

use crate::checks_run_commands::records::{
    RESULT_FILE, asked_place, canonical_directory, check_directory, emit, launches, open_file,
    redact, reserve, result_of, start_of, state_of, told, write_json,
};
use clap::Args;
use larch_core::{
    RepositoryRead as _, Revision,
    checked_run::{CheckCommand, CheckEnd, CheckRecord, EXIT_UNPROVEN, Subject, Verdict},
    redact_secrets,
    review_engine::checks::{Demanded, Launch, may_be_vouched, owed as answer},
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

const VOUCHED_FILE: &str = "vouched.json";
/// Longest word of an owner's.
const WORD_CHARS: usize = 600;

/// The owner's word for one check's output.
#[derive(Deserialize, Serialize)]
struct Vouched {
    text: String,
}

/// Arguments of `checks owed`.
#[derive(Args, Debug)]
pub struct OwedArguments {
    /// The checkout that has the commit: its top directory, absolute.
    #[arg(long)]
    repo_root: PathBuf,
    /// The step's private directory, as `checks run` got it.
    #[arg(long)]
    tmpdir: PathBuf,
    /// A JSON file: `read`, the files whose rules were read, and `checks`, each
    /// with its `rule`, its `words` and, below the top, its `directory`.
    #[arg(long)]
    demanded: PathBuf,
    /// The commit whose tree the checks have to have passed on.
    #[arg(long, default_value = "HEAD")]
    head: String,
}

/// Arguments of `checks vouch`.
#[derive(Args, Debug)]
pub struct VouchArguments {
    /// The directory that the answer of an unverified check names after `log`.
    #[arg(long, conflicts_with_all = ["repo_root", "tmpdir", "directory", "words"], required_unless_present = "words")]
    check: Option<PathBuf>,
    /// What the output shows, on one line.
    #[arg(long)]
    text: String,
    /// For a check that `checks run` doesn't support and that was run by hand on
    /// the commit now checked out: its checkout.
    #[arg(long, requires = "words")]
    repo_root: Option<PathBuf>,
    /// Where in the checkout it ran, when not in its top directory.
    #[arg(long, requires = "words")]
    directory: Option<PathBuf>,
    /// The step's private directory.
    #[arg(long, requires = "words")]
    tmpdir: Option<PathBuf>,
    /// The words of the check that was run by hand.
    #[arg(last = true, requires_all = ["repo_root", "tmpdir"])]
    words: Vec<String>,
}

/// `checks owed`.
pub fn owed(arguments: &OwedArguments) -> ExitCode {
    finish("checks owed", standing(arguments))
}

/// `checks vouch`.
pub fn vouch(arguments: &VouchArguments) -> ExitCode {
    finish("checks vouch", vouched(arguments).map(|text| (text, 0)))
}

fn finish(name: &str, result: Result<(String, u8), String>) -> ExitCode {
    match result {
        Ok((text, exit)) if emit(&text) => ExitCode::from(exit),
        Ok(_) => ExitCode::FAILURE,
        Err(why) => {
            eprintln!("{name}: {}", told(&why));
            ExitCode::FAILURE
        }
    }
}

fn standing(arguments: &OwedArguments) -> Result<(String, u8), String> {
    let place = asked_place(&arguments.repo_root, None, &arguments.tmpdir)?;
    let commit = place
        .repository
        .resolve_revision(&Revision::new(format!("{}^{{commit}}", arguments.head)))
        .map_err(|_| format!("{} names no commit of the checkout", arguments.head))?;
    let tree = place
        .tree_of(&commit)
        .ok_or_else(|| format!("the tree of {} can't be read", arguments.head))?;
    let text = fs::read_to_string(&arguments.demanded)
        .map_err(|error| format!("{}: {error}", arguments.demanded.display()))?;
    let demanded =
        Demanded::parse(&text).map_err(|why| format!("{}: {why}", arguments.demanded.display()))?;
    let subjects: Vec<Result<Subject, String>> = (demanded.checks.iter())
        .map(|demand| place.subject_on(&commit, Path::new(&demand.directory), &demand.words))
        .collect();
    let launches = recorded(&place.checks)?;
    let (text, exit) = answer(&demanded, &tree, &subjects, &launches);
    // The owner wrote most of it, so it may hold what no agent should read.
    let mut shown = String::new();
    for line in text.lines() {
        shown.push_str(&redact(line, false)?.0);
        shown.push('\n');
    }
    Ok((redact_secrets(&shown).text().to_owned(), exit))
}

/// `line` with every kind of secret redacted.
fn without_secret(line: &str) -> Result<String, String> {
    Ok(redact_secrets(&redact(line, false)?.0).text().to_owned())
}

/// Every check started in `checks`, in order.
pub fn recorded(checks: &Path) -> Result<Vec<Launch>, String> {
    launches(checks)?
        .into_iter()
        .map(|(_, directory)| {
            Ok(Launch {
                state: state_of(&directory)?,
                vouched: word_in(&directory)
                    .map_err(|error| format!("{}: {error}", directory.display()))?,
                directory: directory.display().to_string(),
            })
        })
        .collect()
}

fn word_in(directory: &Path) -> io::Result<Option<String>> {
    match open_file(&directory.join(VOUCHED_FILE)) {
        Ok(file) => {
            let vouched: Vouched = serde_json::from_reader(file)?;
            Ok(Some(vouched.text))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn vouched(arguments: &VouchArguments) -> Result<String, String> {
    let text = told(&without_secret(arguments.text.trim())?);
    if text.is_empty() || text.chars().count() > WORD_CHARS {
        return Err(format!("--text takes 1 to {WORD_CHARS} characters"));
    }
    let directory = match &arguments.check {
        Some(check) => {
            check_directory(check).map_err(|error| format!("{}: {error}", check.display()))?
        }
        None => by_hand(arguments)?,
    };
    let failed = |error: io::Error| format!("{}: {error}", directory.display());
    let record = result_of(&directory)
        .map_err(failed)?
        .ok_or_else(|| format!("{} has no result", directory.display()))?;
    may_be_vouched(&record)?;
    if word_in(&directory).map_err(failed)?.is_some() {
        return Err(format!(
            "{} has the owner's word already",
            directory.display()
        ));
    }
    write_json(&directory, VOUCHED_FILE, &Vouched { text }).map_err(failed)?;
    let start = start_of(&directory).map_err(failed)?;
    let counts = if record.held && start.subject.is_some() {
        "it counts for the tree it ran on"
    } else {
        "it counts for no tree: the checkout had changes that no commit holds"
    };
    Ok(format!("vouched {}; {counts}\n", directory.display()))
}

/// Record a check that larch can't run and that the owner says it ran by hand.
fn by_hand(arguments: &VouchArguments) -> Result<PathBuf, String> {
    let (Some(repo_root), Some(tmpdir)) = (&arguments.repo_root, &arguments.tmpdir) else {
        return Err("--repo-root and --tmpdir are missing".to_owned());
    };
    let words = &arguments.words;
    // Every agent of the step reads the words.
    let line = words.join(" ");
    if line.lines().count() != 1 || without_secret(&line)? != line {
        return Err("the check's words hold a secret or more than one line".to_owned());
    }
    let place = asked_place(repo_root, arguments.directory.as_deref(), tmpdir)?;
    if CheckCommand::parse_in(words, place.at_top()).is_ok() {
        return Err("`checks run` supports this check: run it there".to_owned());
    }
    let start = place.start(words.clone(), None);
    if start.subject.is_none() {
        return Err(
            "the checkout has changes that no commit holds, so the run counts for no tree"
                .to_owned(),
        );
    }
    let (directory, _lock) = reserve(&place.checks, &start)?;
    let record = CheckRecord {
        start,
        seconds: 0,
        end: CheckEnd::Exited(0),
        verdict: Verdict::Unverified,
        why: "it was run by hand, and larch saw nothing of it".to_owned(),
        exit: EXIT_UNPROVEN,
        log_complete: false,
        stdout_bytes: 0,
        stderr_bytes: 0,
        tests: None,
        hooks: None,
        warnings: 0,
        held: true,
        vouchable: true,
        repeats: None,
    };
    write_json(&directory, RESULT_FILE, &record)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    canonical_directory(&directory, "the record")
}
