//! `review-panel`: a whole review or check round (#9990). It makes every
//! reviewer's call at once, each with its one retry, has the independent
//! judge sort what they raised, and prints the list that is left to settle.
//!
//! Each call is `review-cli`'s own and the sorting `sort-findings`', so the
//! round's files say how far it is: the same command again goes on from
//! there, and makes no call that ended again.

use super::{BUSY_EXIT, FAILED_EXIT, STOPPED_EXIT, review_cli_verb, sorting::sort_findings_verb};
use crate::implement_epic_commands::{
    Outcome, ReviewCliArgs, ReviewPanelArgs, Run, SortFindingsArgs, Verb,
    posting::UNCONFIRMED_EXIT, round_inputs,
};
use larch_core::implement_epic::{
    calls::Calls,
    checks::Files,
    inputs::{self, Inputs},
    panel_answer,
    panel_pins::{Cli, Role},
    sorting::{Route, record},
    step_panel::ORDINARY,
};
use std::{
    path::{Path, PathBuf},
    thread,
};

/// One `--call`: who answers whose part, for which findings, with what.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    cli: Cli,
    reviewer: Cli,
    only: Option<String>,
    brief: PathBuf,
    clone: PathBuf,
}

/// Read `--call <who> <brief> <clone>`, `<who>` being
/// `<cli>[/<reviewer it stands in for>][:<findings>]`.
fn part(values: &[String]) -> Result<Part, String> {
    let [who, brief, clone] = values else {
        return Err("--call takes a reviewer, its brief and its clone".to_owned());
    };
    let (names, only) = who
        .split_once(':')
        .map_or((who.as_str(), None), |(names, only)| {
            (names, Some(only.to_owned()))
        });
    let (cli, reviewer) = names.split_once('/').unwrap_or((names, names));
    let known = |name| Cli::parse(name).ok_or_else(|| format!("--call `{who}` names no CLI"));
    Ok(Part {
        cli: known(cli)?,
        reviewer: known(reviewer)?,
        only,
        brief: brief.into(),
        clone: clone.into(),
    })
}

/// How a reviewer's calls ended.
pub struct Ended {
    lines: Vec<String>,
    /// The last call's exit; [`BUSY_EXIT`] for a refusal.
    code: u8,
}

/// Make `part`'s call, and its one retry when it failed: two calls at most,
/// also where a failed one left no file of its end.
fn answered(
    call: impl Fn(&ReviewCliArgs) -> Verb,
    args: &ReviewPanelArgs,
    dir: &Path,
    part: &Part,
) -> Ended {
    let name = part.cli.as_str();
    let mut lines = Vec::new();
    let mut retry = false;
    loop {
        let due = round_inputs::trusted(dir).map(|files| {
            let of = part.reviewer.as_str();
            let answer = panel_answer::file_name(Role::Review, &args.round.to_string(), of);
            // An answer that is there may still have to be posted, which the
            // call that wrote it does again with no CLI.
            Calls::ended(&files, args.round)
                .due(of, name)
                .or_else(|| files.contains_key(&answer).then_some(2))
        });
        let attempt = match due {
            Ok(Some(attempt)) => {
                if retry {
                    2
                } else {
                    attempt
                }
            }
            Ok(None) => {
                lines.push(format!("{name}: out after its retry"));
                return Ended {
                    lines,
                    code: FAILED_EXIT,
                };
            }
            Err(why) => {
                lines.push(format!("{name}: refused {why}"));
                return Ended {
                    lines,
                    code: BUSY_EXIT,
                };
            }
        };
        let given = ReviewCliArgs {
            run: Some(args.run.clone()),
            step: Some(args.step.clone()),
            cli: Some(name.to_owned()),
            role: Some(args.role.clone()),
            brief: Some(part.brief.clone()),
            clone: Some(part.clone.clone()),
            round: Some(args.round.to_string()),
            attempt: Some(attempt.to_string()),
            prs: Some(args.prs.clone()),
            findings: args.findings.clone(),
            answers: args.answers.clone(),
            before: args.before.clone(),
            only: part.only.clone(),
            for_cli: (part.reviewer != part.cli).then(|| part.reviewer.as_str().to_owned()),
            thread: None,
            paths: args.paths.clone(),
            post: args.prs.split(',').next().map(str::to_owned),
            work: None,
            inputs: None,
        };
        let outcome = call(&given)
            .unwrap_or_else(|why| Outcome::with_code(vec![format!("refused {why}")], BUSY_EXIT));
        lines.extend(outcome.lines.iter().map(|line| format!("{name}: {line}")));
        if outcome.code != FAILED_EXIT || attempt == 2 {
            return Ended {
                lines,
                code: outcome.code,
            };
        }
        retry = true;
    }
}

/// Every part's calls by `call`, at once. Each has its own thread, since a
/// call waits for the round's lock without giving way to another.
#[expect(
    clippy::needless_collect,
    reason = "every call starts before the first is waited for"
)]
pub fn at_once(
    call: impl Fn(&ReviewCliArgs) -> Verb + Sync,
    args: &ReviewPanelArgs,
    dir: &Path,
    parts: &[Part],
) -> Vec<Ended> {
    let call = &call;
    thread::scope(|scope| {
        let calls: Vec<_> = parts
            .iter()
            .map(|part| scope.spawn(move || answered(call, args, dir, part)))
            .collect();
        calls
            .into_iter()
            .map(|call| {
                call.join().unwrap_or_else(|_| Ended {
                    lines: vec!["refused a call ended without its result".to_owned()],
                    code: BUSY_EXIT,
                })
            })
            .collect()
    })
}

/// Every part's calls by `call`, one part after another: a test's forge and
/// environment are its own thread's.
#[cfg(test)]
pub fn in_turn(
    call: impl Fn(&ReviewCliArgs) -> Verb,
    args: &ReviewPanelArgs,
    dir: &Path,
    parts: &[Part],
) -> Vec<Ended> {
    parts
        .iter()
        .map(|part| answered(&call, args, dir, part))
        .collect()
}

/// Who took part in the round, and who still has to.
struct Took {
    /// The reviewers whose answer is there.
    ran: Vec<String>,
    /// Those of the panel who failed their retry.
    failed: Vec<String>,
    /// Those with neither, or for a check with no answer. Opus is one in a
    /// review that no ordinary reviewer answered: it stands in for them.
    missing: Vec<String>,
}

/// The reviewers a review's `parts` leave out: each of the round's panel with
/// no answer, no call here and calls left.
///
/// # Errors
/// As [`round_inputs::review_panel`].
fn left_out(args: &ReviewPanelArgs, dir: &Path, parts: &[Part]) -> Result<Vec<String>, String> {
    let mut panel = round_inputs::review_panel(dir, &args.step, args.round)?;
    let files = round_inputs::trusted(dir)?;
    let calls = Calls::ended(&files, args.round);
    panel.retain(|name| {
        !answered_by(&files, args.round, name)
            && calls.failed(name, name).is_none()
            && parts.iter().all(|part| part.reviewer.as_str() != name)
    });
    Ok(panel)
}

/// Whether `reviewer`'s part of round `round` has its answer.
fn answered_by(files: &Files, round: u32, reviewer: &str) -> bool {
    files.contains_key(&panel_answer::file_name(
        Role::Review,
        &round.to_string(),
        reviewer,
    ))
}

/// Who took part in round `round`, by its record and its files.
fn took(files: &Files, round: u32, parts: &[Part]) -> Result<Took, String> {
    let bound = inputs::of_round(files, round)?
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let calls = Calls::ended(files, round);
    let there = |name: &str| answered_by(files, round, name);
    let check = !bound.plan.is_empty();
    let mut asked = if check {
        bound.plan.into_iter().map(|share| share.reviewer).collect()
    } else {
        bound.panel
    };
    for part in parts {
        let name = part.reviewer.as_str().to_owned();
        if !asked.contains(&name) {
            asked.push(name);
        }
    }
    let opus = Cli::Opus.as_str().to_owned();
    if !check
        && !ORDINARY.iter().any(|cli| there(cli.as_str()))
        && ORDINARY
            .iter()
            .all(|cli| calls.failed(cli.as_str(), cli.as_str()).is_some())
        && !asked.contains(&opus)
    {
        asked.push(opus);
    }
    let mut took = Took {
        ran: Vec::new(),
        failed: Vec::new(),
        missing: Vec::new(),
    };
    for name in asked {
        if there(&name) {
            took.ran.push(name);
        } else if !check && calls.failed(&name, &name).is_some() {
            took.failed.push(name);
        } else {
            took.missing.push(name);
        }
    }
    Ok(took)
}

/// The findings left for settlement, each under the names its finders gave
/// it.
fn left(files: &Files, round: u32) -> Result<Vec<String>, String> {
    let Some(sorted) = record::read(files, round)? else {
        return Ok(Vec::new());
    };
    let mut lines = Vec::new();
    for claim in sorted.routed(Route::Keep) {
        lines.push(format!(
            "## {}: blocking: {}",
            record::sources(claim),
            claim.title
        ));
        for text in &claim.texts {
            lines.extend(text.lines().map(str::to_owned));
        }
    }
    Ok(lines)
}

/// `none` for no name.
fn named(names: &[String]) -> String {
    if names.is_empty() {
        "-".to_owned()
    } else {
        names.join(",")
    }
}

pub fn review_panel_verb(args: &ReviewPanelArgs) -> Verb {
    review_panel(
        args,
        // A test's forge is its own thread's.
        #[cfg(test)]
        |args, dir, parts| in_turn(review_cli_verb, args, dir, parts),
        #[cfg(not(test))]
        |args, dir, parts| at_once(review_cli_verb, args, dir, parts),
        sort_findings_verb,
    )
}

/// Run the round, its calls by `all` and its sorting by `sort`.
///
/// # Errors
/// Refuses, before a call, another role, no `--call`, one not in its form,
/// two of one clone or one reviewer's part, and a review whose step has no
/// recorded panel or one of whose reviewers is left out.
pub fn review_panel(
    args: &ReviewPanelArgs,
    all: impl FnOnce(&ReviewPanelArgs, &Path, &[Part]) -> Vec<Ended>,
    sort: impl FnOnce(&SortFindingsArgs) -> Verb,
) -> Verb {
    let run = Run::open(&args.run)?;
    let dir = run.step_dir(&args.step)?;
    if !matches!(Role::parse(&args.role), Some(Role::Review | Role::Check)) {
        return Err(format!(
            "--role `{}` is no round's: review or check",
            args.role
        ));
    }
    let parts = args
        .call
        .chunks(3)
        .map(part)
        .collect::<Result<Vec<_>, _>>()?;
    let judge = parts.first().ok_or("no --call was given")?.clone.clone();
    for (at, one) in parts.iter().enumerate() {
        if parts[..at]
            .iter()
            .any(|other| other.clone == one.clone || other.reviewer == one.reviewer)
        {
            return Err(format!(
                "two --call have one clone, or answer {}'s part",
                one.reviewer.as_str()
            ));
        }
    }
    if Role::parse(&args.role) == Some(Role::Review) {
        let left = left_out(args, &dir, &parts)?;
        if !left.is_empty() {
            return Err(format!(
                "round {} is owed by {}, with no `--call` here: give every reviewer of the panel one",
                args.round,
                left.join(",")
            ));
        }
    }
    let ended = all(args, &dir, &parts);
    let mut lines = Vec::new();
    let codes: Vec<u8> = ended.iter().map(|one| one.code).collect();
    lines.extend(ended.into_iter().flat_map(|one| one.lines));
    // None of these spent a call: the same command again goes on.
    for (code, why) in [
        (STOPPED_EXIT, "stopped"),
        (
            BUSY_EXIT,
            "unfinished: a call was refused, as its line says",
        ),
        (
            UNCONFIRMED_EXIT,
            "unconfirmed: an answer is not on the PR yet",
        ),
    ] {
        if codes.contains(&code) {
            lines.push(why.to_owned());
            return Ok(Outcome::with_code(lines, code));
        }
    }
    let took = took(&round_inputs::trusted(&dir)?, args.round, &parts)?;
    let who = format!("ran {} failed {}", named(&took.ran), named(&took.failed));
    if !took.missing.is_empty() || took.ran.is_empty() {
        lines.push(format!(
            "unanswered {} {who} missing {}",
            args.round,
            named(&took.missing)
        ));
        return Ok(Outcome::with_code(lines, FAILED_EXIT));
    }
    let sorted = sort(&SortFindingsArgs {
        run: args.run.clone(),
        step: args.step.clone(),
        round: args.round,
        prs: args.prs.clone(),
        clone: judge,
    })?;
    lines.extend(sorted.lines);
    if sorted.code != 0 {
        return Ok(Outcome::with_code(lines, sorted.code));
    }
    lines.extend(left(&round_inputs::trusted(&dir)?, args.round)?);
    lines.push(format!("answered {} {who}", args.round));
    Ok(Outcome::ok(lines))
}

#[cfg(test)]
mod tests {
    use super::{Part, part};
    use larch_core::implement_epic::panel_pins::Cli;

    fn read(who: &str) -> Result<Part, String> {
        part(&[who.to_owned(), "b.md".to_owned(), "c".to_owned()])
    }

    #[test]
    fn a_call_names_its_reviewer_its_stand_in_and_its_findings() {
        let own = read("codex").expect("own");
        assert_eq!((own.cli, own.reviewer), (Cli::Codex, Cli::Codex));
        assert_eq!(own.only, None);
        let substitute = read("opus/sonnet:1,3").expect("substitute");
        assert_eq!(
            (substitute.cli, substitute.reviewer),
            (Cli::Opus, Cli::Sonnet)
        );
        assert_eq!(substitute.only.as_deref(), Some("1,3"));
        for wrong in ["", "gpt", "opus/", "/codex"] {
            read(wrong).expect_err(wrong);
        }
    }
}
