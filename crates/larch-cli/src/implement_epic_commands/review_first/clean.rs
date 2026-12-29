//! The two files of a review with nothing left to triage, a first review's or a
//! later one's (#9800, #10081): the triage, with its settlement, and the
//! compiled list, each with no item.
//!
//! They are made by the checks and posts of a review with findings, and each
//! only when it is missing, an owner's own being used as it is.

use crate::implement_epic_commands::{
    Outcome, Run, SettleArgs, locks,
    posting::{UNCONFIRMED_EXIT, Unposted},
    review_cli::panel::standing,
    round_files, steps,
};
use larch_core::implement_epic::{
    agreement::held_answer,
    checks::Files,
    forge::RunForge,
    handback::compiled::Compiled,
    inputs::{self, Inputs},
};

/// Why a record was not made or posted.
pub(super) enum Stop {
    /// What the round lacks.
    Held(String),
    /// A post nobody can say landed: its line.
    Pending(String),
    Failed(String),
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

/// Hold every answer of `ran` to say either a finding or `result: none`.
///
/// # Errors
/// The first that says neither.
pub(super) fn said_so(files: &Files, round: u32, ran: &[String]) -> Result<(), String> {
    for name in ran {
        let text = files.get(&format!("findings-{round}-{name}.md"));
        held_answer(round, name, text.map_or("", String::as_str))?;
    }
    Ok(())
}

/// Make and post both files of `round`, whose reviewers `ran` read `heads`, and
/// return the compiled list as checked.
///
/// # Errors
/// [`Stop`]'s cases.
pub(super) async fn records(
    forge: &dyn RunForge,
    run: &Run,
    (step, round, pr): (&str, u32, &str),
    (heads, ran): (&[String], &[String]),
) -> Result<Compiled, Stop> {
    let dir = run.step_dir(step)?;
    let heads = heads.join(",");
    let post =
        async |file: &str| match round_files::posted(forge, run, (step, pr, file), None).await {
            Ok(_) => Ok(()),
            Err(Unposted::Pending(question)) => {
                Err(Stop::Pending(format!("pending {pr} {file} {question}")))
            }
            Err(Unposted::Failed(why)) => Err(Stop::Failed(why)),
        };
    let triage = format!("triage-{round}.md");
    locks::create(
        &dir.join(&triage),
        &format!("heads: {heads}\nreviewers: {}\n", ran.join(" ")),
    )?;
    post(&triage).await?;
    let settled = steps::settle(&SettleArgs {
        dir: dir.clone(),
        round,
    })?;
    if settled.lines.last().map(String::as_str) != Some("due compile") {
        return Err(Stop::Held(settled.lines.join("; ")));
    }
    let list = format!("findings-{round}.md");
    locks::create(&dir.join(&list), &format!("heads: {heads}\n"))?;
    let compiled = steps::checked_list(run, step, &dir, round)?;
    post(&list).await?;
    Ok(compiled)
}

/// Both files of a review of `review-panel` that left nothing to triage. With
/// nothing to say it adds no line, so the round's own stays the last one.
///
/// # Errors
/// A round with no record, an answer that says nothing, and [`Stop`]'s cases
/// other than a pending post, whose line ends the outcome.
pub(in crate::implement_epic_commands) async fn record(
    forge: &dyn RunForge,
    run: &Run,
    (step, round): (&str, u32),
    files: &Files,
) -> Result<Outcome, String> {
    let bound = inputs::of_round(files, round)?
        .ok_or_else(|| format!("round {round} has no {}", Inputs::file(round)))?;
    let ran = standing(&run.step_dir(step)?, step, round)?.ran;
    said_so(files, round, &ran)?;
    let pr = &bound.prs[0].reference;
    match records(forge, run, (step, round, pr), (&bound.heads(), &ran)).await {
        Ok(_) => Ok(Outcome::ok(Vec::new())),
        Err(Stop::Pending(line)) => Ok(Outcome::with_code(vec![line], UNCONFIRMED_EXIT)),
        Err(Stop::Held(why) | Stop::Failed(why)) => Err(format!("round {round}: {why}")),
    }
}
