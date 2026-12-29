//! `review-panel`: a whole review or check round (#9990). It makes every
//! reviewer's call at once, each with its one retry, has the independent
//! judge sort what they raised, and prints the list that is left to settle.
//!
//! Each call is `review-cli`'s own and the sorting `sort-findings`', so the
//! round's files say how far it is: the same command again goes on from
//! there, and makes no call that ended again.

use super::super::binding::with_forge;
use super::super::review_first::clean;
use super::{
    BUSY_EXIT, FAILED_EXIT, STOPPED_EXIT, later_round,
    lost::{
        Cut, all_rows, cut_off, keep_saved, lost_parts, none_uncertain, saved, settled, write_end,
    },
    not_passed, review_cli_verb,
    sorting::{JUDGE, UNCERTAIN_EXIT, sort_findings_verb},
};
use crate::implement_epic_commands::{
    Outcome, ReviewCliArgs, ReviewPanelArgs, Run, SortFindingsArgs, Verb,
    posting::{UNCONFIRMED_EXIT, owes_key},
    round_inputs, step_log,
    work::usage_rows,
};
use larch_core::implement_epic::{
    calls::Calls,
    checks::{Files, answered_by},
    cost::cli::UsageRow,
    inputs::{self, Inputs},
    panel_answer,
    panel_pins::{Cli, Role},
    sorting::{Claim, Inventory, Route, record},
    step_panel::{ORDINARY, unread_ordinary},
    timeline::{Review, Seat},
    utc_now, waiting,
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

/// Make `part`'s call, and its one retry when it failed: two calls at most. A
/// call that ended counts by its file or by its usage row, as in [`standing`].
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
        let due = Evidence::read(dir, &args.step, args.round).map(|evidence| {
            let of = part.reviewer.as_str();
            let answer = panel_answer::file_name(Role::Review, &args.round.to_string(), of);
            let role = Role::parse(&args.role).unwrap_or(Role::Check);
            // An answer that is there may still have to be posted, which the
            // call that wrote it does again with no CLI.
            evidence
                .due(&evidence.calls(role), of, name)
                .or_else(|| evidence.files.contains_key(&answer).then_some(2))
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

/// A round's evidence, as the agreement reads it: its files with no stray
/// addition, and the step's usage rows.
struct Evidence {
    files: Files,
    rows: Vec<UsageRow>,
    round: u32,
    /// Its answers that are to be replaced ([`owes_key`]).
    unfit: Vec<String>,
}

impl Evidence {
    fn read(dir: &Path, step: &str, round: u32) -> Result<Self, String> {
        let mut files = round_inputs::trusted(dir)?;
        inputs::drop_strays(step, &mut files);
        let unfit = (files.iter())
            .filter(|(name, text)| owes_key(dir, name, text))
            .map(|(name, _)| name.clone())
            .collect();
        Ok(Self {
            files,
            rows: usage_rows(dir)?,
            round,
            unfit,
        })
    }

    /// The round's ended calls: a review's in the usage table too, which names
    /// no reviewer a check's substitute stood in for.
    fn calls(&self, role: Role) -> Calls<'_> {
        let calls = Calls::ended(&self.files, self.round);
        if role == Role::Check {
            calls
        } else {
            calls.with_reviews(&self.rows, self.round)
        }
    }

    /// The attempt that `by`'s next call for `reviewer`'s part is. A retry that
    /// answered, whose answer is not there, is made again: the answer was set
    /// aside, as one that can't be posted is (#10119).
    fn due(&self, calls: &Calls<'_>, reviewer: &str, by: &str) -> Option<u8> {
        let name = panel_answer::file_name(Role::Review, &self.round.to_string(), reviewer);
        calls.due(reviewer, by).or_else(|| {
            let gone = !self.files.contains_key(&name) && calls.failed(reviewer, by).is_none();
            gone.then_some(2)
        })
    }

    /// Whether `reviewer`'s part of the round, of `role`, has its answer: its
    /// file, not one to be replaced, and no newer call of the one who gave it
    /// that failed.
    fn answered(&self, calls: &Calls<'_>, role: Role, reviewer: &str) -> bool {
        let name = panel_answer::file_name(Role::Review, &self.round.to_string(), reviewer);
        self.files.get(&name).is_some_and(|text| {
            !self.unfit.contains(&name)
                && calls.answered(reviewer, answered_by(role, reviewer, text)) != Some(false)
        })
    }
}

/// Who took part in the round, and who still has to.
pub struct Took {
    /// The reviewers whose answer is there.
    pub ran: Vec<String>,
    /// Those of the panel who failed their retry.
    pub failed: Vec<String>,
    /// Those with neither, or for a check with no answer. Opus is one in a
    /// review whose ordinary reviewers are all out: it stands in for them.
    pub missing: Vec<String>,
}

impl Took {
    /// `ran <reviewers> failed <reviewers or ->`.
    fn who(&self) -> String {
        format!("ran {} failed {}", named(&self.ran), named(&self.failed))
    }

    /// The last line of a round whose reviewers all answered or are out, and
    /// its exit status.
    pub fn end(&self, round: u32) -> (String, u8) {
        let who = self.who();
        if self.missing.is_empty() && !self.ran.is_empty() {
            return (format!("answered {round} {who}"), 0);
        }
        let missing = named(&self.missing);
        (
            format!("unanswered {round} {who} missing {missing}"),
            FAILED_EXIT,
        )
    }
}

/// Who took part in review round `round` of the step at `dir` so far.
///
/// # Errors
/// Files, usage rows or a round's record that can't be read.
pub fn standing(dir: &Path, step: &str, round: u32) -> Result<Took, String> {
    let evidence = Evidence::read(dir, step, round)?;
    let logged = panel_asked(dir, &evidence.files, round)?;
    took(&evidence, &logged)
}

/// The panel of review round `round`: its record's, else, for one an earlier
/// larch began, whose record names none, the log's.
///
/// # Errors
/// A record or a log that can't be read.
pub fn panel_asked(dir: &Path, files: &Files, round: u32) -> Result<Vec<String>, String> {
    let bound = inputs::of_round(files, round)?.map_or_else(Vec::new, |record| record.panel);
    if bound.is_empty() {
        round_inputs::panel(dir)
    } else {
        Ok(bound)
    }
}

/// The reviewers a review's `parts` leave out: each of the round's panel with
/// no answer, no call here and calls left.
///
/// # Errors
/// As [`round_inputs::review_panel`].
fn left_out(args: &ReviewPanelArgs, dir: &Path, parts: &[Part]) -> Result<Vec<String>, String> {
    let mut panel = round_inputs::review_panel(dir, &args.step, args.round)?;
    let evidence = Evidence::read(dir, &args.step, args.round)?;
    let calls = evidence.calls(Role::Review);
    panel.retain(|name| {
        !evidence.answered(&calls, Role::Review, name)
            && calls.failed(name, name).is_none()
            && parts.iter().all(|part| part.reviewer.as_str() != name)
    });
    Ok(panel)
}

/// Who took part in the round of `evidence`, by its record, its files and its
/// calls. `more` were asked too, whether or not the record names them.
fn took(evidence: &Evidence, more: &[String]) -> Result<Took, String> {
    let (files, round) = (&evidence.files, evidence.round);
    let bound = inputs::of_round(files, round)?
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let check = !bound.plan.is_empty();
    let role = if check { Role::Check } else { Role::Review };
    let calls = evidence.calls(role);
    let there = |name: &str| evidence.answered(&calls, role, name);
    let mut asked: Vec<String> = if check {
        bound.plan.into_iter().map(|share| share.reviewer).collect()
    } else if bound.panel.is_empty() {
        more.to_vec()
    } else {
        bound.panel
    };
    let recorded = inputs::parts(files, round).map(|(reviewer, _)| reviewer);
    for name in recorded.chain(more.iter().map(String::as_str)) {
        if !asked.iter().any(|one| one == name) {
            asked.push(name.to_owned());
        }
    }
    let given: Vec<&str> = asked.iter().map(String::as_str).collect();
    let opus = Cli::Opus.as_str();
    let stands_in = !check
        && !given.contains(&opus)
        && unread_ordinary(&given, there)
            .is_some_and(|out| out.iter().all(|name| calls.failed(name, name).is_some()));
    if stands_in {
        asked.push(opus.to_owned());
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

/// Write into the step's log who answered round `round`, a review or a check,
/// as its evidence says: its one `review` line (#9800). A stand-in is named once
/// for each reviewer it stands in for, and a reviewer out after its retry as
/// failed.
///
/// # Errors
/// The round's record, its files or the log can't be read, or the log not
/// written.
pub fn log_review(run: &Run, step: &str, round: u32) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    let evidence = Evidence::read(&dir, step, round)?;
    let files = &evidence.files;
    let check = inputs::of_round(files, round)?.is_some_and(|bound| !bound.plan.is_empty());
    let (role, panel) = if check {
        (Role::Check, Vec::new())
    } else {
        (Role::Review, panel_asked(&dir, files, round)?)
    };
    let mut took = took(&evidence, &panel)?;
    let seat = |by: &str, name: &str| -> Result<Seat, String> {
        let cli =
            |name| Cli::parse(name).ok_or_else(|| format!("round {round} names no CLI: {name}"));
        Ok(Seat {
            cli: cli(by)?,
            stands_for: (by != name).then(|| cli(name)).transpose()?,
        })
    };
    let opus = Cli::Opus.as_str();
    let mut ran = Vec::new();
    for name in &took.ran {
        let answer = panel_answer::file_name(Role::Review, &round.to_string(), name);
        let by = files
            .get(&answer)
            .map_or(name.as_str(), |text| answered_by(role, name, text));
        if !check && name == opus && !panel.contains(name) {
            for out in took
                .failed
                .iter()
                .filter(|out| ORDINARY.iter().any(|cli| cli.as_str() == out.as_str()))
            {
                ran.push(seat(opus, out)?);
            }
        } else {
            ran.push(seat(by, name)?);
        }
    }
    if check {
        let calls = evidence.calls(role);
        let out = took
            .ran
            .iter()
            .filter(|name| calls.failed(name, name).is_some());
        took.failed = out.cloned().collect();
    }
    let failed = took
        .failed
        .iter()
        .map(|name| seat(name, name))
        .collect::<Result<_, _>>()?;
    step_log::review(run, step, &Review { round, ran, failed })
}

/// Whether the findings of round `round` are settled as they are: its record,
/// an earlier larch's, asks for no sorting, and nothing sorted them.
fn unfiltered(files: &Files, round: u32) -> bool {
    files.contains_key(&Inputs::file(round))
        && !inputs::asks_sorting(files, round)
        && !files.contains_key(&record::file(round))
}

/// The findings left for settlement, each under the names its finders gave
/// it.
pub fn left(files: &Files, round: u32) -> Result<Vec<String>, String> {
    let kept: Vec<Claim> = if unfiltered(files, round) {
        record::inventory(files, round).claims
    } else if let Some(sorted) = record::read(files, round)? {
        sorted.routed(Route::Keep).cloned().collect()
    } else {
        return Ok(Vec::new());
    };
    let mut lines = Vec::new();
    for claim in &(Inventory { claims: kept }).shown().claims {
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

/// Run the round, and log its `review` line once it ends `answered`.
pub fn review_panel_verb(args: &ReviewPanelArgs) -> Verb {
    logged(args, panel_by(review_cli_verb, args, None))
}

/// `outcome`, the round's `review` line logged when it ended `answered`, and a
/// review with nothing left to triage given its two files.
fn logged(args: &ReviewPanelArgs, outcome: Verb) -> Verb {
    let mut outcome = outcome?;
    if outcome.code != 0 {
        return Ok(outcome);
    }
    let run = Run::open(&args.run)?;
    log_review(&run, &args.step, args.round)?;
    let dir = run.step_dir(&args.step)?;
    let files = round_inputs::trusted(&dir)?;
    if Role::parse(&args.role) == Some(Role::Review)
        && files.contains_key(&Inputs::file(args.round))
        && left(&files, args.round)?.is_empty()
    {
        let recorded = with_forge(&run.epic(), async |forge, _| {
            clean::record(forge, &run, (&args.step, args.round), &files).await
        })?;
        outcome.lines.extend(recorded.lines);
        outcome.code = recorded.code;
    }
    Ok(outcome)
}

/// The round for `review-first`, with no call of a reviewer of `held`, whose
/// earlier call may still have an answer: without theirs the round ends
/// `unanswered`. It logs each session that replaces another ([`noticed`]), and
/// leaves the `review` line to `review-first`, which writes it only once every
/// charge and post of the round is confirmed.
pub fn review_panel_holding(args: &ReviewPanelArgs, held: &[String]) -> Verb {
    panel_by(
        |call| noticed(args, review_cli_verb(call)),
        args,
        Some(held),
    )
}

fn panel_by(
    call: impl Fn(&ReviewCliArgs) -> Verb + Sync,
    args: &ReviewPanelArgs,
    held: Option<&[String]>,
) -> Verb {
    review_panel_with(
        args,
        held,
        // A test's forge is its own thread's.
        #[cfg(test)]
        |args, dir, parts| in_turn(&call, args, dir, parts),
        #[cfg(not(test))]
        |args, dir, parts| at_once(&call, args, dir, parts),
        sort_findings_verb,
    )
}

/// Note in the step's log each session that `outcome`'s call says replaces
/// another, as soon as the call ended: the panel's other calls may outlive
/// the job.
///
/// # Errors
/// The call's own.
pub fn noticed(args: &ReviewPanelArgs, outcome: Verb) -> Verb {
    let mut outcome = outcome?;
    let mut unlogged = Vec::new();
    for line in &outcome.lines {
        if line.starts_with("session ") && line.contains(" replaces ") {
            let logged = Run::open(&args.run).and_then(|run| {
                let entry = waiting::log_line(&utc_now(), "note", line);
                run.log(&args.step, &entry)
            });
            unlogged.extend(logged.err().map(|why| format!("unlogged {line}: {why}")));
        }
    }
    // The call is made and paid for: its answer counts all the same.
    outcome.lines.extend(unlogged);
    Ok(outcome)
}

/// The calls of `parts` that were cut off after their launch and that no
/// evidence settles, each with whose of these parts it holds. One whose answer
/// is saved is recorded as answered first, and holds none; then those that
/// `--spent` names are counted as failed attempts and hold no longer. In a round
/// that a later one passed none is counted or holds: no retry of it is made, and
/// each reviewer's own call is refused with the way on.
///
/// # Errors
/// Evidence that can't be read or written, a call still under way, and a
/// `--spent` of no uncertain call, before any is counted.
fn uncertain(
    args: &ReviewPanelArgs,
    (dir, role): (&Path, Role),
    parts: &[Part],
) -> Result<Vec<Cut>, String> {
    let round = args.round;
    let settled = settled(dir, round, "review-panel")?;
    let whose = lost_parts(dir, &settled)?;
    let rows = all_rows(dir, settled)?;
    let asked: Vec<(&str, Cli)> = (parts.iter())
        .map(|part| (part.reviewer.as_str(), part.cli))
        .collect();
    let evidence = Evidence::read(dir, &args.step, round)?;
    let calls = evidence.calls(role);
    let known = (&evidence.files, &calls);
    let cut = cut_off((&rows, &whose), known, (role, round), &asked);
    let answers = saved(dir, known, round, &cut)?;
    keep_saved(dir, &evidence.files, round, &answers)?;
    // Each look is at the round's evidence as it is by then.
    let holding = || -> Result<Vec<Cut>, String> {
        let evidence = Evidence::read(dir, &args.step, round)?;
        let calls = evidence.calls(role);
        let owing: Vec<(&str, Cli)> = (asked.iter().copied())
            .filter(|(of, by)| {
                !evidence.answered(&calls, role, of)
                    && evidence.due(&calls, of, by.as_str()).is_some()
            })
            .collect();
        let known = (&evidence.files, &calls);
        let mut cut = cut_off((&rows, &whose), known, (role, round), &owing);
        for one in &mut cut {
            let by = one.row.reviewer;
            one.fits.retain(|who| owing.contains(&(who.as_str(), by)));
        }
        cut.retain(|one| !one.fits.is_empty());
        Ok(cut)
    };
    let mut held = holding()?;
    let mut spent = Vec::new();
    for who in args.spent.iter().filter(|who| *who != JUDGE) {
        // The call that is surely its own before one that may be another's.
        let (at, _) = (held.iter().enumerate())
            .filter(|(_, one)| one.fits.contains(who))
            .min_by_key(|(_, one)| one.fits.len())
            .ok_or_else(|| none_uncertain(who, round))?;
        spent.push(held.remove(at).of(who));
    }
    if later_round(dir, round).is_some() {
        return Ok(Vec::new());
    }
    if spent.is_empty() {
        return Ok(held);
    }
    for one in &spent {
        write_end(dir, &evidence.files, round, one, "failed")?;
    }
    holding()
}

/// The `uncertain` line of a held call.
fn uncertain_line(one: &Cut) -> String {
    let who = named(&one.fits);
    let how = if one.fits.len() == 1 {
        format!("by the same command with `--spent {who}`")
    } else {
        format!(
            "by the same command with `--spent` of exactly one of {who}, as nothing says whose part it was"
        )
    };
    one.of(&who).line(&how)
}

/// Run the round, its calls by `all` and its sorting by `sort`. `held` are the
/// reviewers whose uncertain call the caller holds itself; with none given,
/// the round looks for such calls and holds them here.
///
/// # Errors
/// Refuses, before a call, another role, no `--call`, one not in its form,
/// two of one clone or one reviewer's part, and a review whose step has no
/// recorded panel or one of whose reviewers is left out.
pub fn review_panel_with(
    args: &ReviewPanelArgs,
    held: Option<&[String]>,
    all: impl FnOnce(&ReviewPanelArgs, &Path, &[Part]) -> Vec<Ended>,
    sort: impl FnOnce(&SortFindingsArgs) -> Verb,
) -> Verb {
    let run = Run::open(&args.run)?;
    let dir = run.step_dir(&args.step)?;
    let role = Role::parse(&args.role)
        .filter(|role| matches!(role, Role::Review | Role::Check))
        .ok_or_else(|| format!("--role `{}` is no round's: review or check", args.role))?;
    let mut parts = args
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
    if role == Role::Review {
        let mut left = left_out(args, &dir, &parts)?;
        left.retain(|name| !held.is_some_and(|held| held.contains(name)));
        if let Some(name) = left.first() {
            let file = panel_answer::file_name(role, &args.round.to_string(), name);
            not_passed(&dir, (role, args.round), &file)?;
            return Err(format!(
                "round {} is owed by {}, with no `--call` here: give every reviewer of the panel one",
                args.round,
                left.join(",")
            ));
        }
    }
    let given: Vec<String> = (parts.iter())
        .map(|part| part.reviewer.as_str().to_owned())
        .collect();
    let cut = match held {
        Some(_) => Vec::new(),
        None => uncertain(args, (&dir, role), &parts)?,
    };
    // The others go on.
    parts.retain(|part| {
        let who = part.reviewer.as_str();
        !cut.iter().any(|one| one.fits.iter().any(|of| of == who))
    });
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
    if !cut.is_empty() {
        lines.extend(cut.iter().map(uncertain_line));
        return Ok(Outcome::with_code(lines, UNCERTAIN_EXIT));
    }
    let took = took(&Evidence::read(&dir, &args.step, args.round)?, &given)?;
    let (end, code) = took.end(args.round);
    if code != 0 {
        lines.push(end);
        return Ok(Outcome::with_code(lines, code));
    }
    if !(role == Role::Review && unfiltered(&round_inputs::trusted(&dir)?, args.round)) {
        let sorted = sort(&SortFindingsArgs {
            run: args.run.clone(),
            step: args.step.clone(),
            round: args.round,
            prs: args.prs.clone(),
            clone: judge,
            spent: (args.spent.iter().any(|who| who == JUDGE)).then(|| JUDGE.to_owned()),
        })?;
        lines.extend(sorted.lines);
        if sorted.code != 0 {
            return Ok(Outcome::with_code(lines, sorted.code));
        }
    }
    lines.extend(left(&round_inputs::trusted(&dir)?, args.round)?);
    lines.push(end);
    Ok(Outcome::ok(lines))
}

/// [`review_panel_verb`] with the calls by `all` and the sorting by `sort`.
#[cfg(test)]
pub fn review_panel(
    args: &ReviewPanelArgs,
    all: impl FnOnce(&ReviewPanelArgs, &Path, &[Part]) -> Vec<Ended>,
    sort: impl FnOnce(&SortFindingsArgs) -> Verb,
) -> Verb {
    logged(args, review_panel_with(args, None, all, sort))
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
