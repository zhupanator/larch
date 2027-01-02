//! `checks owed` and `checks vouch` (#10467): how the checks that a repository
//! demands stand for one tree, and the owner's word for an output that larch
//! doesn't know. Neither runs a check.

use crate::checks_run_commands::records::{
    Place, RESULT_FILE, asked_place, canonical_directory, check_directory, emit, launches,
    open_file, output_end, redact, reserve, result_of, start_of, state_of, told, write_json,
};
use clap::Args;
use larch_core::{
    ObjectId, RepositoryRead as _, Revision,
    checked_run::{CheckCommand, CheckEnd, CheckRecord, EXIT_UNPROVEN, Subject, Verdict},
    redact_secrets,
    review_engine::{
        checks::{
            Demanded, INSTRUCTIONS, Launch, Standing, as_last_run, last_run, may_be_vouched,
            owed as answer, own_run, standing as check_standing,
        },
        confirmed::{LeftToCi, OwnersWord},
    },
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
/// So many lines of each stream of a check does the reviewer of the owner's word get.
const OUTPUT_LINES: u64 = 60;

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
    let demanded = demanded_at(&place, &commit, &arguments.demanded)?;
    let subjects: Vec<Result<Subject, String>> = (demanded.checks.iter())
        .map(|demand| place.subject_on(&commit, Path::new(&demand.directory), &demand.words))
        .collect();
    let launches = counting(&place, &commit, &demanded, recorded(&place.checks)?)?;
    let (text, exit) = answer(&demanded, &tree, &subjects, &launches);
    // The owner wrote most of it, so it may hold what no agent should read.
    let mut shown = String::new();
    for line in text.lines() {
        shown.push_str(&redact(line, false)?.0);
        shown.push('\n');
    }
    Ok((redact_secrets(&shown).text().to_owned(), exit))
}

/// How the checks of the list in `file` stand on `commit` for a gate: what the
/// owner says of each that rests on its word, and which are left to CI on the PR `of`. A check that passed on the tree stands
/// with the tools it had then ([`as_last_run`]).
///
/// # Errors
/// The checks that aren't shown to have passed, or what can't be read.
pub fn vouched_on(
    place: &Place,
    commit: &ObjectId,
    file: &Path,
    of: &str,
) -> Result<(Vec<OwnersWord>, Vec<LeftToCi>), String> {
    let demanded = demanded_at(place, commit, file)?;
    let launches = counting(place, commit, &demanded, recorded(&place.checks)?)?;
    let (mut words, mut left, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for demand in &demanded.checks {
        let subject = place
            .subject_on(commit, Path::new(&demand.directory), &demand.words)
            .map(|subject| as_last_run(demand, subject, &launches));
        let check = format!("`{}` at {}", demand.words.join(" "), commit.to_hex());
        match (check_standing(demand, &subject, &launches), &subject) {
            (Standing::Passed, _) => {}
            // The list may have changed since the check was left.
            (Standing::LeftToCi(by, why), _) => match place.leaves(commit, demand) {
                Ok(Some(now)) if now == by => left.push(LeftToCi {
                    of: of.to_owned(),
                    check,
                    by,
                    why,
                }),
                Ok(_) => missing.push(format!("{check}: the list no longer leaves it to CI")),
                Err(why) => missing.push(format!("{check}: {why}")),
            },
            (Standing::Missing(why), _) => missing.push(format!("{check}: {why}")),
            (Standing::Vouched(says), Ok(subject)) => {
                let last = last_run(&demand.words, subject, &launches)
                    .ok_or_else(|| format!("{check}: its run is gone"))?;
                let name = last
                    .run()
                    .ok_or_else(|| format!("{check}: its run has no name"))?;
                // Beside the last one, wherever the step's directory was before.
                let directory = Path::new(&last.directory).with_file_name(name);
                let own = launches
                    .iter()
                    .find(|it| Path::new(&it.directory) == directory);
                let began = own.unwrap_or(last).state.start().started_at;
                words.push(OwnersWord {
                    output: output_end(&directory, OUTPUT_LINES)
                        .map_err(|error| format!("{}: {error}", directory.display()))?,
                    check,
                    says,
                    record: format!("{} begun {began}", name.to_string_lossy()),
                });
            }
            (Standing::Vouched(_), Err(why)) => missing.push(format!("{check}: {why}")),
        }
    }
    if missing.is_empty() {
        Ok((words, left))
    } else {
        Err(format!(
            "a demanded check isn't shown to have passed: {}",
            missing.join("; ")
        ))
    }
}

/// The list in `file`, as it is written.
pub fn list_in(file: &Path) -> Result<Demanded, String> {
    fs::read_to_string(file)
        .map_err(|error| error.to_string())
        .and_then(|text| Demanded::parse(&text))
        .map_err(|why| format!("{}: {why}", file.display()))
}

/// Refuse words that a record may not hold: every agent of the step reads it.
pub fn recordable(words: &[String]) -> Result<(), String> {
    let line = words.join(" ");
    if line.lines().count() != 1 || without_secret(&line)? != line {
        return Err("the check's words hold a secret or more than one line".to_owned());
    }
    Ok(())
}

/// The list in `file` of what the repository demands for `commit`. Every reader of
/// such a list for a gate takes it from here.
///
/// # Errors
/// What is wrong with it. One that read no instructions is refused where `commit`
/// or its accepted base has some: a change can't take them away for itself.
pub fn demanded_at(place: &Place, commit: &ObjectId, file: &Path) -> Result<Demanded, String> {
    let demanded = list_in(file)?;
    if demanded.read.is_empty() {
        without_instructions(place, commit, file)?;
        // Without any branch of `origin` only the commit itself can tell.
        if let Some(base) = place.accepted_base(commit)? {
            without_instructions(place, &base, file)?;
        }
    }
    Ok(demanded)
}

fn without_instructions(place: &Place, commit: &ObjectId, file: &Path) -> Result<(), String> {
    for name in INSTRUCTIONS {
        if place.text_at(commit, name)?.is_some() {
            return Err(format!(
                "{}: `read` names no file, and {name} is at the top of {}: read it, and name it there",
                file.display(),
                commit.to_hex()
            ));
        }
    }
    Ok(())
}

/// `launches` without the runs by hand of a check that larch runs itself: none of
/// them stands for the check that `demanded` has for `commit`. Every reader for a
/// gate takes them from here.
///
/// # Errors
/// When it can't be told whether larch runs such a check.
pub fn counting(
    place: &Place,
    commit: &ObjectId,
    demanded: &Demanded,
    mut launches: Vec<Launch>,
) -> Result<Vec<Launch>, String> {
    for demand in &demanded.checks {
        let by_hand = |launch: &Launch| {
            let start = launch.state.start();
            start.by_hand
                && start.command == demand.words
                && (start.subject.as_ref())
                    .is_some_and(|subject| subject.directory == demand.directory)
        };
        if launches.iter().any(by_hand) && place.runs(commit, demand)? {
            launches.retain(|launch| !by_hand(launch));
        }
    }
    Ok(launches)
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
    let text = told(arguments.text.trim());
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
    recordable(words)?;
    let place = asked_place(repo_root, arguments.directory.as_deref(), tmpdir)?;
    if CheckCommand::parse_in(words, place.at_top()).is_ok() {
        return Err("`checks run` supports this check: run it there".to_owned());
    }
    let mut start = place.start(words.clone(), None);
    start.by_hand = true;
    if start.subject.is_none() {
        return Err(
            "the checkout has changes that no commit holds, so the run counts for no tree"
                .to_owned(),
        );
    }
    if let Some(run) = own_run(words, start.subject.as_ref(), &recorded(&place.checks)?) {
        return Err(format!(
            "larch ran this check on this tree ({run}): read that run, or run it again with `checks run`"
        ));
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
        left_to: None,
    };
    write_json(&directory, RESULT_FILE, &record)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    canonical_directory(&directory, "the record")
}
